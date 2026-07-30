//! Gitana-backed durable storage for the Pulsars compiler framework.
//!
//! Each [`GitanaStorage`] namespace owns three direct Git tree refs:
//! `records`, `memos`, and `current`. Immutable compiler records and replaceable
//! memo candidates are updated with persistent path-copy trees, while
//! publication atomically replaces the small `current` tree. The adapter uses
//! trees directly: it creates neither commits nor reflogs.
//!
//! # Repository layout
//!
//! For a namespace `NAME`, the adapter owns exactly these refs:
//!
//! ```text
//! refs/pulsars/compiler/NAME/records
//! refs/pulsars/compiler/NAME/memos
//! refs/pulsars/compiler/NAME/current
//! ```
//!
//! Every ref targets a Git tree object directly. Each root contains a `.format`
//! blob identifying this layout version. Record identities are represented as
//! lowercase hexadecimal path components, with the final high-cardinality
//! identity split across two one-byte fan-out directories:
//!
//! ```text
//! records/
//!   .format
//!   artifacts/<schema>/<codec>/<aa>/<bb>/<remaining-content-id>
//!   service-states/<service>/<codec>/<aa>/<bb>/<remaining-value-id>
//!   dependency-generations/<aa>/<bb>/<remaining-content-id>
//!   revisions/<aa>/<bb>/<remaining-revision-id>
//!
//! memos/
//!   .format
//!   <aa>/<bb>/<remaining-invocation-id>/<implementation-id>
//!
//! current/
//!   .format
//!   revision   # raw 32-byte RevisionId blob
//!   records/   # tree entry pointing at the published records snapshot
//! ```
//!
//! The `current` tree therefore binds a semantic revision to the exact records
//! root which was observed when it was published. Reading current state checks
//! that its revision record is present in that attached snapshot.
//!
//! # Update and failure semantics
//!
//! Record and memo writes copy only the trees along the changed path and reuse
//! every untouched subtree object id. A ref compare-and-swap race reloads the
//! winner and retries: distinct immutable record writes merge, while competing
//! bytes for one immutable key return
//! [`StoreOutcome::Conflict`].
//! Memo selectors are replaceable, so the last successful ref update is
//! retained.
//!
//! Semantic publication first checks the caller's expected [`RevisionId`],
//! selects a valid records root containing the next revision record, constructs
//! a new `current` tree, and compare-and-swaps only the `current` ref. Existing
//! layout corruption is reported as [`GitanaStorageError::Layout`], never
//! converted into an ordinary cache miss. Repository I/O and ref-lock failures
//! remain concrete Gitana errors through [`GitanaStorageError::Repository`].
//!
//! The first implementation is append-only. It does not delete unreachable
//! trees or blobs, compact snapshots, create Git history, or run garbage
//! collection; those policies belong above or beside this storage attachment.

mod tree;

use std::sync::Arc;

use gitana_file_store::FileStore;
use gitana_object::{HashAlgorithm, ObjectId};
use gitana_repository::{ReflogIntent, Repository, RepositoryError};
use pulsars_compiler::{
	EncodedRecord, ImplementationId, InvocationId, PublishOutcome, RecordKey, RevisionId, Storage,
	StoreOutcome,
};
use thiserror::Error;

use crate::tree::{TreeMap, TreeValue};

const FORMAT_PATH: &str = ".format";
const FORMAT_BYTES: &[u8] = b"pulsars-compiler-gitana/tree/v1\n";
const BLOB_MODE: &str = "100644";
const TREE_MODE: &str = "40000";

/// A malformed or incompatible Git tree layout.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum LayoutError {
	/// A referenced object had the wrong Git object kind.
	#[error("object {object} at {path} is {actual}, expected {expected}")]
	WrongObjectKind {
		/// Logical path being read.
		path: String,
		/// Hex object id.
		object: String,
		/// Actual Git object kind.
		actual: String,
		/// Required Git object kind.
		expected: &'static str,
	},
	/// A tree entry used a mode incompatible with its position.
	#[error("tree entry {path} has invalid mode {mode}")]
	InvalidMode {
		/// Logical entry path.
		path: String,
		/// Observed octal Git mode.
		mode: String,
	},
	/// A tree contained the same name more than once.
	#[error("tree at {path} contains duplicate entry {name}")]
	DuplicateEntry {
		/// Logical tree path.
		path: String,
		/// Repeated name.
		name: String,
	},
	/// A fixed-shape tree contained an entry outside its schema.
	#[error("tree at {path} contains unexpected entry {name}")]
	UnexpectedEntry {
		/// Logical tree path.
		path: String,
		/// Unexpected entry.
		name: String,
	},
	/// A fixed-shape tree omitted a required entry.
	#[error("tree at {path} is missing required entry {name}")]
	MissingEntry {
		/// Logical tree path.
		path: String,
		/// Missing entry.
		name: String,
	},
	/// A tree entry used a name Git cannot represent as one path component.
	#[error("tree at {path} contains invalid entry name {name:?}")]
	InvalidName {
		/// Logical tree path.
		path: String,
		/// Invalid entry name.
		name: String,
	},
	/// A path component was an ordinary file where a directory was required.
	#[error("tree path {path} is a file where a directory is required")]
	FileDirectoryCollision {
		/// Logical path at the collision.
		path: String,
	},
	/// A tree's format marker was absent or incompatible.
	#[error("tree at {path} has a missing or incompatible format marker")]
	InvalidFormat {
		/// Ref or tree path being validated.
		path: String,
	},
	/// The current publication tree did not contain a valid revision id.
	#[error("current tree revision has {actual} bytes, expected 32")]
	InvalidRevisionWidth {
		/// Observed byte count.
		actual: usize,
	},
	/// The selected records snapshot omitted the published revision manifest.
	#[error("records snapshot is missing revision {revision}")]
	MissingRevisionRecord {
		/// Missing semantic revision.
		revision: RevisionId,
	},
}

/// Failure from Gitana-backed compiler storage.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GitanaStorageError {
	/// The requested namespace cannot form the adapter's private Git refs.
	#[error(
		"invalid compiler storage namespace {namespace:?}; expected 1-64 ASCII characters, beginning with an alphanumeric and containing only alphanumerics, '_' or '-'"
	)]
	InvalidNamespace {
		/// Rejected namespace.
		namespace: String,
	},
	/// Gitana could not access or update the repository.
	#[error(transparent)]
	Repository(#[from] RepositoryError),
	/// A future compiler version supplied a record family this adapter does not know.
	#[error("unsupported compiler storage record key {0:?}")]
	UnsupportedRecordKey(RecordKey),
	/// Existing Git objects do not satisfy this adapter's layout contract.
	#[error(transparent)]
	Layout(#[from] LayoutError),
}

/// One namespace of durable compiler state stored in a Gitana repository.
///
/// The repository must have been initialized before operations which resolve or
/// update refs. Clones share the repository and the same namespace.
pub struct GitanaStorage<F, H: HashAlgorithm> {
	repository: Arc<Repository<F, H>>,
	namespace: String,
	records_ref_name: String,
	memos_ref_name: String,
	current_ref_name: String,
}

impl<F, H: HashAlgorithm> Clone for GitanaStorage<F, H> {
	fn clone(&self) -> Self {
		Self {
			repository: self.repository.clone(),
			namespace: self.namespace.clone(),
			records_ref_name: self.records_ref_name.clone(),
			memos_ref_name: self.memos_ref_name.clone(),
			current_ref_name: self.current_ref_name.clone(),
		}
	}
}

impl<F, H> GitanaStorage<F, H>
where
	F: FileStore,
	H: HashAlgorithm,
{
	/// Creates an adapter which owns `repository`.
	pub fn new(
		repository: Repository<F, H>,
		namespace: impl Into<String>,
	) -> Result<Self, GitanaStorageError> {
		Self::from_shared(Arc::new(repository), namespace)
	}

	/// Creates an adapter sharing an existing repository.
	pub fn from_shared(
		repository: Arc<Repository<F, H>>,
		namespace: impl Into<String>,
	) -> Result<Self, GitanaStorageError> {
		let namespace = namespace.into();
		validate_namespace(&namespace)?;
		let prefix = format!("refs/pulsars/compiler/{namespace}");
		Ok(Self {
			repository,
			namespace,
			records_ref_name: format!("{prefix}/records"),
			memos_ref_name: format!("{prefix}/memos"),
			current_ref_name: format!("{prefix}/current"),
		})
	}

	/// Borrows the underlying Gitana repository.
	#[must_use]
	pub fn repository(&self) -> &Repository<F, H> {
		&self.repository
	}

	/// Returns this complete compiler-history namespace.
	#[must_use]
	pub fn namespace(&self) -> &str {
		&self.namespace
	}

	/// Returns the direct tree ref containing immutable records.
	#[must_use]
	pub fn records_ref_name(&self) -> &str {
		&self.records_ref_name
	}

	/// Returns the direct tree ref containing memo candidates.
	#[must_use]
	pub fn memos_ref_name(&self) -> &str {
		&self.memos_ref_name
	}

	/// Returns the direct tree ref containing the current publication.
	#[must_use]
	pub fn current_ref_name(&self) -> &str {
		&self.current_ref_name
	}

	fn trees(&self) -> TreeMap<'_, F, H> {
		TreeMap::new(&self.repository)
	}

	async fn resolve_ref(&self, name: &str) -> Result<Option<ObjectId<H>>, GitanaStorageError> {
		Ok(self.repository.refs().resolve(name).await?)
	}

	async fn load_blob_from_root(
		&self,
		root: ObjectId<H>,
		path: &[String],
		label: &str,
	) -> Result<Option<Arc<[u8]>>, GitanaStorageError> {
		let trees = self.trees();
		match trees.lookup(root, path, label).await? {
			None => Ok(None),
			Some(TreeValue::Blob(id)) => {
				let logical = format!("{label}/{}", path.join("/"));
				Ok(Some(Arc::from(trees.read_blob(id, &logical).await?)))
			}
			Some(TreeValue::Tree(_)) => Err(
				LayoutError::FileDirectoryCollision {
					path: format!("{label}/{}", path.join("/")),
				}
				.into(),
			),
		}
	}

	async fn revision_from_current_root(
		&self,
		root: ObjectId<H>,
	) -> Result<RevisionId, GitanaStorageError> {
		let trees = self.trees();
		trees
			.validate_exact_root(
				root,
				self.current_ref_name(),
				&[
					(FORMAT_PATH, BLOB_MODE),
					("records", TREE_MODE),
					("revision", BLOB_MODE),
				],
			)
			.await?;
		trees
			.validate_formatted_root(root, self.current_ref_name())
			.await?;

		let revision_path = vec!["revision".to_owned()];
		let Some(TreeValue::Blob(revision_blob)) = trees
			.lookup(root, &revision_path, self.current_ref_name())
			.await?
		else {
			return Err(
				LayoutError::MissingEntry {
					path: self.current_ref_name().to_owned(),
					name: "revision".to_owned(),
				}
				.into(),
			);
		};
		let revision_bytes = trees
			.read_blob(
				revision_blob,
				&format!("{}/revision", self.current_ref_name()),
			)
			.await?;
		let revision_raw: [u8; 32] =
			revision_bytes
				.as_slice()
				.try_into()
				.map_err(|_| LayoutError::InvalidRevisionWidth {
					actual: revision_bytes.len(),
				})?;
		let revision = RevisionId::new(revision_raw);

		let records_path = vec!["records".to_owned()];
		let Some(TreeValue::Tree(records)) = trees
			.lookup(root, &records_path, self.current_ref_name())
			.await?
		else {
			return Err(
				LayoutError::MissingEntry {
					path: self.current_ref_name().to_owned(),
					name: "records".to_owned(),
				}
				.into(),
			);
		};
		trees
			.validate_formatted_root(records, "current/records")
			.await?;
		if self
			.load_blob_from_root(
				records,
				&record_path(RecordKey::Revision(revision))?,
				"current/records",
			)
			.await?
			.is_none()
		{
			return Err(LayoutError::MissingRevisionRecord { revision }.into());
		}

		Ok(revision)
	}

	async fn build_current_root(
		&self,
		revision: RevisionId,
		records: ObjectId<H>,
	) -> Result<ObjectId<H>, GitanaStorageError> {
		let trees = self.trees();
		let revision_blob = trees.write_blob(revision.as_bytes()).await?;
		let root = trees.new_formatted_root().await?;
		let revision_path = vec!["revision".to_owned()];
		let root = trees
			.upsert(
				root,
				&revision_path,
				TreeValue::Blob(revision_blob),
				self.current_ref_name(),
			)
			.await?;
		let records_path = vec!["records".to_owned()];
		trees
			.upsert(
				root,
				&records_path,
				TreeValue::Tree(records),
				self.current_ref_name(),
			)
			.await
	}
}

fn validate_namespace(namespace: &str) -> Result<(), GitanaStorageError> {
	let valid = (1..=64).contains(&namespace.len())
		&& namespace
			.bytes()
			.next()
			.is_some_and(|byte| byte.is_ascii_alphanumeric())
		&& namespace
			.bytes()
			.skip(1)
			.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
	if valid {
		Ok(())
	} else {
		Err(GitanaStorageError::InvalidNamespace {
			namespace: namespace.to_owned(),
		})
	}
}

impl<F, H> Storage for GitanaStorage<F, H>
where
	F: FileStore + 'static,
	H: HashAlgorithm,
{
	type Error = GitanaStorageError;

	async fn load_record(&self, key: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
		let Some(root) = self.resolve_ref(self.records_ref_name()).await? else {
			return Ok(None);
		};
		self
			.trees()
			.validate_formatted_root(root, self.records_ref_name())
			.await?;
		self
			.load_blob_from_root(root, &record_path(key)?, self.records_ref_name())
			.await
	}

	async fn store_record(&self, record: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
		let (key, bytes) = record.into_parts();
		let path = record_path(key)?;
		let trees = self.trees();
		let blob = trees.write_blob(&bytes).await?;

		loop {
			let expected = self.resolve_ref(self.records_ref_name()).await?;
			let root = match expected {
				Some(root) => {
					trees
						.validate_formatted_root(root, self.records_ref_name())
						.await?;
					root
				}
				None => trees.new_formatted_root().await?,
			};
			if let Some(existing) = self
				.load_blob_from_root(root, &path, self.records_ref_name())
				.await?
			{
				return Ok(if existing.as_ref() == bytes.as_ref() {
					StoreOutcome::Unchanged
				} else {
					StoreOutcome::Conflict
				});
			}
			let updated = trees
				.upsert(root, &path, TreeValue::Blob(blob), self.records_ref_name())
				.await?;
			match self
				.repository
				.refs()
				.update_ref(
					self.records_ref_name(),
					updated,
					expected,
					ReflogIntent::Skip,
				)
				.await
			{
				Ok(()) => return Ok(StoreOutcome::Stored),
				Err(RepositoryError::RefMoved { .. }) => continue,
				Err(error) => return Err(error.into()),
			}
		}
	}

	async fn load_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
	) -> Result<Option<Arc<[u8]>>, Self::Error> {
		let Some(root) = self.resolve_ref(self.memos_ref_name()).await? else {
			return Ok(None);
		};
		self
			.trees()
			.validate_formatted_root(root, self.memos_ref_name())
			.await?;
		self
			.load_blob_from_root(
				root,
				&memo_path(invocation, implementation),
				self.memos_ref_name(),
			)
			.await
	}

	async fn store_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
		memo: Arc<[u8]>,
	) -> Result<(), Self::Error> {
		let path = memo_path(invocation, implementation);
		let trees = self.trees();
		let blob = trees.write_blob(&memo).await?;
		loop {
			let expected = self.resolve_ref(self.memos_ref_name()).await?;
			let root = match expected {
				Some(root) => {
					trees
						.validate_formatted_root(root, self.memos_ref_name())
						.await?;
					root
				}
				None => trees.new_formatted_root().await?,
			};
			if let Some(existing) = self
				.load_blob_from_root(root, &path, self.memos_ref_name())
				.await?
				&& existing.as_ref() == memo.as_ref()
			{
				return Ok(());
			}
			let updated = trees
				.upsert(root, &path, TreeValue::Blob(blob), self.memos_ref_name())
				.await?;
			match self
				.repository
				.refs()
				.update_ref(self.memos_ref_name(), updated, expected, ReflogIntent::Skip)
				.await
			{
				Ok(()) => return Ok(()),
				Err(RepositoryError::RefMoved { .. }) => continue,
				Err(error) => return Err(error.into()),
			}
		}
	}

	async fn current_revision(&self) -> Result<Option<RevisionId>, Self::Error> {
		let Some(root) = self.resolve_ref(self.current_ref_name()).await? else {
			return Ok(None);
		};
		Ok(Some(self.revision_from_current_root(root).await?))
	}

	async fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> Result<PublishOutcome, Self::Error> {
		loop {
			let expected_root = self.resolve_ref(self.current_ref_name()).await?;
			let actual = match expected_root {
				Some(root) => Some(self.revision_from_current_root(root).await?),
				None => None,
			};
			if actual != expected {
				return Ok(PublishOutcome::Conflict { actual });
			}

			let Some(records) = self.resolve_ref(self.records_ref_name()).await? else {
				return Err(LayoutError::MissingRevisionRecord { revision: next }.into());
			};
			self
				.trees()
				.validate_formatted_root(records, self.records_ref_name())
				.await?;
			if self
				.load_blob_from_root(
					records,
					&record_path(RecordKey::Revision(next))?,
					self.records_ref_name(),
				)
				.await?
				.is_none()
			{
				return Err(LayoutError::MissingRevisionRecord { revision: next }.into());
			}

			let updated = self.build_current_root(next, records).await?;
			match self
				.repository
				.refs()
				.update_ref(
					self.current_ref_name(),
					updated,
					expected_root,
					ReflogIntent::Skip,
				)
				.await
			{
				Ok(()) => return Ok(PublishOutcome::Published),
				Err(RepositoryError::RefMoved { .. }) => continue,
				Err(error) => return Err(error.into()),
			}
		}
	}
}

fn record_path(key: RecordKey) -> Result<Vec<String>, GitanaStorageError> {
	let path = match key {
		RecordKey::Artifact {
			schema,
			codec,
			content,
		} => {
			let mut path = vec![
				"artifacts".to_owned(),
				hex(schema.as_bytes()),
				hex(codec.as_bytes()),
			];
			path.extend(fanout(content.as_bytes()));
			path
		}
		RecordKey::ServiceState {
			service,
			codec,
			value,
		} => {
			let mut path = vec![
				"service-states".to_owned(),
				hex(service.as_bytes()),
				hex(codec.as_bytes()),
			];
			path.extend(fanout(value.as_bytes()));
			path
		}
		RecordKey::DependencyGenerations { content } => {
			let mut path = vec!["dependency-generations".to_owned()];
			path.extend(fanout(content.as_bytes()));
			path
		}
		RecordKey::Revision(revision) => {
			let mut path = vec!["revisions".to_owned()];
			path.extend(fanout(revision.as_bytes()));
			path
		}
		_ => return Err(GitanaStorageError::UnsupportedRecordKey(key)),
	};
	Ok(path)
}

fn memo_path(invocation: InvocationId, implementation: ImplementationId) -> Vec<String> {
	let mut path = fanout(invocation.as_bytes());
	path.push(hex(implementation.as_bytes()));
	path
}

fn fanout(bytes: &[u8; 32]) -> Vec<String> {
	let identity = hex(bytes);
	vec![
		identity[..2].to_owned(),
		identity[2..4].to_owned(),
		identity[4..].to_owned(),
	]
}

fn hex(bytes: &[u8]) -> String {
	const DIGITS: &[u8; 16] = b"0123456789abcdef";
	let mut output = String::with_capacity(bytes.len() * 2);
	for byte in bytes {
		output.push(DIGITS[(byte >> 4) as usize] as char);
		output.push(DIGITS[(byte & 0x0f) as usize] as char);
	}
	output
}
