use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

use gitana_file_store::FileStore;
use gitana_object::{encode_tree, parse_tree, HashAlgorithm, ObjectId, ObjectKind, TreeEntry};
use gitana_repository::{Repository, RepositoryError};

use crate::{GitanaStorageError, LayoutError, FORMAT_BYTES, FORMAT_PATH};

const BLOB_MODE: &str = "100644";
const TREE_MODE: &str = "40000";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TreeValue<H: HashAlgorithm> {
	Blob(ObjectId<H>),
	Tree(ObjectId<H>),
}

impl<H: HashAlgorithm> TreeValue<H> {
	fn id(self) -> ObjectId<H> {
		match self {
			Self::Blob(id) | Self::Tree(id) => id,
		}
	}

	fn mode(self) -> &'static str {
		match self {
			Self::Blob(_) => BLOB_MODE,
			Self::Tree(_) => TREE_MODE,
		}
	}
}

pub(crate) struct TreeMap<'a, F, H: HashAlgorithm> {
	repository: &'a Repository<F, H>,
}

impl<'a, F, H> TreeMap<'a, F, H>
where
	F: FileStore,
	H: HashAlgorithm,
{
	pub(crate) fn new(repository: &'a Repository<F, H>) -> Self {
		Self { repository }
	}

	pub(crate) async fn new_formatted_root(&self) -> Result<ObjectId<H>, GitanaStorageError> {
		let marker = self.write_blob(FORMAT_BYTES).await?;
		self
			.write_tree(&[TreeEntry {
				mode: BLOB_MODE.to_owned(),
				name: FORMAT_PATH.to_owned(),
				id: marker,
			}])
			.await
	}

	pub(crate) async fn validate_formatted_root(
		&self,
		root: ObjectId<H>,
		label: &str,
	) -> Result<(), GitanaStorageError> {
		let marker_path = vec![FORMAT_PATH.to_owned()];
		let Some(TreeValue::Blob(marker)) = self.lookup(root, &marker_path, label).await? else {
			return Err(
				LayoutError::InvalidFormat {
					path: label.to_owned(),
				}
				.into(),
			);
		};
		let bytes = self
			.read_blob(marker, &format!("{label}/{FORMAT_PATH}"))
			.await?;
		if bytes == FORMAT_BYTES {
			Ok(())
		} else {
			Err(
				LayoutError::InvalidFormat {
					path: label.to_owned(),
				}
				.into(),
			)
		}
	}

	pub(crate) async fn validate_exact_root(
		&self,
		root: ObjectId<H>,
		label: &str,
		expected: &[(&str, &str)],
	) -> Result<(), GitanaStorageError> {
		let entries = self.read_tree(root, label).await?;
		for entry in &entries {
			let Some((_, mode)) = expected.iter().find(|(name, _)| *name == entry.name) else {
				return Err(
					LayoutError::UnexpectedEntry {
						path: label.to_owned(),
						name: entry.name.clone(),
					}
					.into(),
				);
			};
			if entry.mode != *mode {
				return Err(
					LayoutError::InvalidMode {
						path: format!("{label}/{}", entry.name),
						mode: entry.mode.clone(),
					}
					.into(),
				);
			}
		}
		for (name, _) in expected {
			if !entries.iter().any(|entry| entry.name == *name) {
				return Err(
					LayoutError::MissingEntry {
						path: label.to_owned(),
						name: (*name).to_owned(),
					}
					.into(),
				);
			}
		}
		Ok(())
	}

	pub(crate) async fn lookup(
		&self,
		root: ObjectId<H>,
		path: &[String],
		label: &str,
	) -> Result<Option<TreeValue<H>>, GitanaStorageError> {
		let mut current = root;
		let mut logical = label.to_owned();
		for (index, component) in path.iter().enumerate() {
			let entries = self.read_tree(current, &logical).await?;
			let Some(entry) = entries.into_iter().find(|entry| entry.name == *component) else {
				return Ok(None);
			};
			logical.push('/');
			logical.push_str(component);
			let value = match entry.mode.as_str() {
				BLOB_MODE => TreeValue::Blob(entry.id),
				TREE_MODE => TreeValue::Tree(entry.id),
				_ => unreachable!("read_tree validates every entry mode"),
			};
			if index + 1 == path.len() {
				return Ok(Some(value));
			}
			match value {
				TreeValue::Tree(id) => current = id,
				TreeValue::Blob(_) => {
					return Err(LayoutError::FileDirectoryCollision { path: logical }.into());
				}
			}
		}
		Ok(Some(TreeValue::Tree(root)))
	}

	pub(crate) async fn read_blob(
		&self,
		id: ObjectId<H>,
		path: &str,
	) -> Result<Vec<u8>, GitanaStorageError> {
		let (kind, bytes) = self
			.repository
			.objects()
			.read_object(&id)
			.await
			.map_err(RepositoryError::from)?;
		if kind != ObjectKind::Blob {
			return Err(wrong_kind(id, path, kind, "blob").into());
		}
		Ok(bytes)
	}

	pub(crate) async fn write_blob(&self, bytes: &[u8]) -> Result<ObjectId<H>, GitanaStorageError> {
		self
			.repository
			.objects()
			.write_object(ObjectKind::Blob, bytes)
			.await
			.map_err(RepositoryError::from)
			.map_err(Into::into)
	}

	pub(crate) async fn upsert(
		&self,
		root: ObjectId<H>,
		path: &[String],
		value: TreeValue<H>,
		label: &str,
	) -> Result<ObjectId<H>, GitanaStorageError> {
		assert!(!path.is_empty(), "tree upsert paths must not be empty");
		self.upsert_tree(Some(root), path, value, label).await
	}

	fn upsert_tree<'b>(
		&'b self,
		current: Option<ObjectId<H>>,
		path: &'b [String],
		value: TreeValue<H>,
		logical: &'b str,
	) -> Pin<Box<dyn Future<Output = Result<ObjectId<H>, GitanaStorageError>> + Send + 'b>> {
		Box::pin(async move {
			let mut entries = match current {
				Some(id) => self.read_tree(id, logical).await?,
				None => Vec::new(),
			};
			let component = &path[0];
			let position = entries.iter().position(|entry| entry.name == *component);
			let mut child_path = String::with_capacity(logical.len() + component.len() + 1);
			child_path.push_str(logical);
			child_path.push('/');
			child_path.push_str(component);

			if path.len() == 1 {
				if let Some(index) = position {
					let existing_is_tree = entries[index].mode == TREE_MODE;
					let new_is_tree = value.mode() == TREE_MODE;
					if existing_is_tree != new_is_tree {
						return Err(LayoutError::FileDirectoryCollision { path: child_path }.into());
					}
					entries[index].id = value.id();
				} else {
					entries.push(TreeEntry {
						mode: value.mode().to_owned(),
						name: component.clone(),
						id: value.id(),
					});
				}
			} else {
				let child = match position {
					Some(index) if entries[index].mode == TREE_MODE => Some(entries[index].id),
					Some(_) => {
						return Err(LayoutError::FileDirectoryCollision { path: child_path }.into());
					}
					None => None,
				};
				let updated = self
					.upsert_tree(child, &path[1..], value, &child_path)
					.await?;
				if let Some(index) = position {
					entries[index].id = updated;
				} else {
					entries.push(TreeEntry {
						mode: TREE_MODE.to_owned(),
						name: component.clone(),
						id: updated,
					});
				}
			}

			self.write_tree(&entries).await
		})
	}

	async fn read_tree(
		&self,
		id: ObjectId<H>,
		path: &str,
	) -> Result<Vec<TreeEntry<H>>, GitanaStorageError> {
		let (kind, bytes) = self
			.repository
			.objects()
			.read_object(&id)
			.await
			.map_err(RepositoryError::from)?;
		if kind != ObjectKind::Tree {
			return Err(wrong_kind(id, path, kind, "tree").into());
		}
		let entries = parse_tree::<H>(&bytes).map_err(RepositoryError::from)?;
		let mut names = HashSet::with_capacity(entries.len());
		for entry in &entries {
			if entry.name.is_empty()
				|| entry.name == "."
				|| entry.name == ".."
				|| entry.name.contains('/')
			{
				return Err(
					LayoutError::InvalidName {
						path: path.to_owned(),
						name: entry.name.clone(),
					}
					.into(),
				);
			}
			if !names.insert(entry.name.clone()) {
				return Err(
					LayoutError::DuplicateEntry {
						path: path.to_owned(),
						name: entry.name.clone(),
					}
					.into(),
				);
			}
			if !matches!(entry.mode.as_str(), BLOB_MODE | TREE_MODE) {
				return Err(
					LayoutError::InvalidMode {
						path: format!("{path}/{}", entry.name),
						mode: entry.mode.clone(),
					}
					.into(),
				);
			}
		}
		Ok(entries)
	}

	async fn write_tree(&self, entries: &[TreeEntry<H>]) -> Result<ObjectId<H>, GitanaStorageError> {
		self
			.repository
			.objects()
			.write_object(ObjectKind::Tree, &encode_tree(entries))
			.await
			.map_err(RepositoryError::from)
			.map_err(Into::into)
	}
}

fn wrong_kind<H: HashAlgorithm>(
	id: ObjectId<H>,
	path: &str,
	actual: ObjectKind,
	expected: &'static str,
) -> LayoutError {
	LayoutError::WrongObjectKind {
		path: path.to_owned(),
		object: id.to_hex(),
		actual: actual.as_str().to_owned(),
		expected,
	}
}
