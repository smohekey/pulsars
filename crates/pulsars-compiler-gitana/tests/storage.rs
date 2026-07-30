use std::fmt::Debug;
use std::sync::Arc;

use gitana_file_store_memory::MemoryFileStore;
use gitana_object::{encode_tree, parse_tree, ObjectId, ObjectKind, Sha256, TreeEntry};
use gitana_object_store::ObjectStore;
use gitana_repository::{ReflogIntent, Repository};
use pulsars_compiler::{
	CodecId, ContentId, EncodedRecord, ImplementationId, InvocationId, MemoryStorage, PublishOutcome,
	RecordKey, RevisionId, SchemaId, ServiceId, Storage, StoreOutcome, ValueId,
};
use pulsars_compiler_gitana::{GitanaStorage, GitanaStorageError, LayoutError};

type TestRepository = Repository<MemoryFileStore, Sha256>;
type TestStorage = GitanaStorage<MemoryFileStore, Sha256>;

const FORMAT_BYTES: &[u8] = b"pulsars-compiler-gitana/tree/v1\n";

async fn repository() -> Arc<TestRepository> {
	let repository = Repository::new(ObjectStore::new(MemoryFileStore::new()));
	repository.init().await.expect("initialize repository");
	Arc::new(repository)
}

async fn storage(namespace: &str) -> TestStorage {
	GitanaStorage::from_shared(repository().await, namespace).expect("valid namespace")
}

fn revision(byte: u8) -> RevisionId {
	RevisionId::new([byte; 32])
}

fn artifact(content: u8) -> RecordKey {
	RecordKey::Artifact {
		schema: SchemaId::new([1; 32]),
		codec: CodecId::new([2; 32]),
		content: ContentId::new([content; 32]),
	}
}

async fn assert_storage_contract<S>(storage: &S)
where
	S: Storage,
	S::Error: Debug,
{
	let key = artifact(3);
	assert_eq!(storage.load_record(key).await.expect("load"), None);
	assert_eq!(
		storage
			.store_record(EncodedRecord::new(key, &b"artifact"[..]))
			.await
			.expect("store"),
		StoreOutcome::Stored
	);
	assert_eq!(
		storage
			.store_record(EncodedRecord::new(key, &b"artifact"[..]))
			.await
			.expect("store idempotently"),
		StoreOutcome::Unchanged
	);
	assert_eq!(
		storage
			.store_record(EncodedRecord::new(key, &b"different"[..]))
			.await
			.expect("store conflicting"),
		StoreOutcome::Conflict
	);
	assert_eq!(
		storage.load_record(key).await.expect("reload").as_deref(),
		Some(&b"artifact"[..])
	);

	let invocation = InvocationId::new([4; 32]);
	let implementation = ImplementationId::new([5; 32]);
	assert_eq!(
		storage
			.load_memo_candidate(invocation, implementation)
			.await
			.expect("load memo"),
		None
	);
	storage
		.store_memo_candidate(invocation, implementation, Arc::from(&b"first"[..]))
		.await
		.expect("store memo");
	storage
		.store_memo_candidate(invocation, implementation, Arc::from(&b"second"[..]))
		.await
		.expect("replace memo");
	assert_eq!(
		storage
			.load_memo_candidate(invocation, implementation)
			.await
			.expect("reload memo")
			.as_deref(),
		Some(&b"second"[..])
	);

	let first = revision(6);
	let second = revision(7);
	for id in [first, second] {
		assert_eq!(
			storage
				.store_record(EncodedRecord::new(
					RecordKey::Revision(id),
					id.as_bytes().as_slice(),
				))
				.await
				.expect("store revision"),
			StoreOutcome::Stored
		);
	}
	assert_eq!(
		storage.current_revision().await.expect("current revision"),
		None
	);
	assert_eq!(
		storage
			.compare_exchange_revision(None, first)
			.await
			.expect("publish first"),
		PublishOutcome::Published
	);
	assert_eq!(
		storage
			.compare_exchange_revision(None, second)
			.await
			.expect("reject stale publication"),
		PublishOutcome::Conflict {
			actual: Some(first)
		}
	);
	assert_eq!(
		storage
			.compare_exchange_revision(Some(first), second)
			.await
			.expect("publish second"),
		PublishOutcome::Published
	);
	assert_eq!(
		storage.current_revision().await.expect("current revision"),
		Some(second)
	);
}

#[tokio::test]
async fn memory_and_gitana_implement_the_same_storage_contract() {
	assert_storage_contract(&MemoryStorage::new()).await;
	assert_storage_contract(&storage("conformance").await).await;
}

#[tokio::test]
async fn validates_namespaces_before_repository_access() {
	let repository: TestRepository = Repository::new(ObjectStore::new(MemoryFileStore::new()));
	for invalid in ["", "-leading", "_leading", "contains/slash", "has.dot"] {
		assert!(matches!(
			GitanaStorage::new(repository_for_validation(), invalid),
			Err(GitanaStorageError::InvalidNamespace { .. })
		));
	}
	assert!(matches!(
		GitanaStorage::new(repository, "a".repeat(65)),
		Err(GitanaStorageError::InvalidNamespace { .. })
	));
	let valid = GitanaStorage::new(repository_for_validation(), "Language_01-history")
		.expect("valid namespace");
	assert_eq!(valid.namespace(), "Language_01-history");
	assert_eq!(
		valid.records_ref_name(),
		"refs/pulsars/compiler/Language_01-history/records"
	);
}

fn repository_for_validation() -> TestRepository {
	Repository::new(ObjectStore::new(MemoryFileStore::new()))
}

#[tokio::test]
async fn supports_every_record_family() {
	let storage = storage("record-families").await;
	let records = [
		artifact(10),
		RecordKey::ServiceState {
			service: ServiceId::new([11; 32]),
			codec: CodecId::new([12; 32]),
			value: ValueId::new([13; 32]),
		},
		RecordKey::DependencyGenerations {
			content: ContentId::new([14; 32]),
		},
		RecordKey::Revision(revision(15)),
	];
	for (index, key) in records.into_iter().enumerate() {
		let bytes: Arc<[u8]> = Arc::from(vec![index as u8, 0xfe]);
		assert_eq!(
			storage
				.store_record(EncodedRecord::new(key, bytes.clone()))
				.await
				.expect("store"),
			StoreOutcome::Stored
		);
		assert_eq!(storage.load_record(key).await.expect("load"), Some(bytes));
	}
}

#[tokio::test]
async fn clones_and_fresh_adapters_share_one_namespace() {
	let repository = repository().await;
	let first = GitanaStorage::from_shared(repository.clone(), "shared").expect("adapter");
	let clone = first.clone();
	let reopened = GitanaStorage::from_shared(repository, "shared").expect("adapter");
	let key = artifact(20);
	first
		.store_record(EncodedRecord::new(key, &b"shared"[..]))
		.await
		.expect("store");
	assert_eq!(
		clone.load_record(key).await.expect("clone load").as_deref(),
		Some(&b"shared"[..])
	);
	assert_eq!(
		reopened
			.load_record(key)
			.await
			.expect("reopened load")
			.as_deref(),
		Some(&b"shared"[..])
	);
}

#[tokio::test]
async fn namespaces_isolate_records_memos_and_publication() {
	let repository = repository().await;
	let first = GitanaStorage::from_shared(repository.clone(), "first").expect("adapter");
	let second = GitanaStorage::from_shared(repository, "second").expect("adapter");
	let key = artifact(21);
	first
		.store_record(EncodedRecord::new(key, &b"only-first"[..]))
		.await
		.expect("store");
	first
		.store_memo_candidate(
			InvocationId::new([22; 32]),
			ImplementationId::new([23; 32]),
			Arc::from(&b"memo"[..]),
		)
		.await
		.expect("memo");
	assert_eq!(second.load_record(key).await.expect("load"), None);
	assert_eq!(
		second
			.load_memo_candidate(InvocationId::new([22; 32]), ImplementationId::new([23; 32]),)
			.await
			.expect("memo"),
		None
	);
	assert_eq!(second.current_revision().await.expect("current"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_distinct_records_are_merged() {
	let storage = storage("record-race").await;
	let first = storage.clone();
	let second = storage.clone();
	let first_key = artifact(30);
	let second_key = artifact(31);
	let (first_result, second_result) = tokio::join!(
		first.store_record(EncodedRecord::new(first_key, &b"first"[..])),
		second.store_record(EncodedRecord::new(second_key, &b"second"[..])),
	);
	assert_eq!(first_result.expect("first"), StoreOutcome::Stored);
	assert_eq!(second_result.expect("second"), StoreOutcome::Stored);
	assert_eq!(
		storage
			.load_record(first_key)
			.await
			.expect("first load")
			.as_deref(),
		Some(&b"first"[..])
	);
	assert_eq!(
		storage
			.load_record(second_key)
			.await
			.expect("second load")
			.as_deref(),
		Some(&b"second"[..])
	);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_conflicting_records_have_one_winner() {
	let storage = storage("record-conflict").await;
	let first = storage.clone();
	let second = storage.clone();
	let key = artifact(32);
	let (first_result, second_result) = tokio::join!(
		first.store_record(EncodedRecord::new(key, &b"first"[..])),
		second.store_record(EncodedRecord::new(key, &b"second"[..])),
	);
	let outcomes = [first_result.expect("first"), second_result.expect("second")];
	assert_eq!(
		outcomes
			.iter()
			.filter(|outcome| **outcome == StoreOutcome::Stored)
			.count(),
		1
	);
	assert_eq!(
		outcomes
			.iter()
			.filter(|outcome| **outcome == StoreOutcome::Conflict)
			.count(),
		1
	);
	let stored = storage
		.load_record(key)
		.await
		.expect("load")
		.expect("value");
	assert!(stored.as_ref() == b"first" || stored.as_ref() == b"second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_memo_replacement_keeps_a_complete_candidate() {
	let storage = storage("memo-race").await;
	let invocation = InvocationId::new([33; 32]);
	let implementation = ImplementationId::new([34; 32]);
	let first = storage.clone();
	let second = storage.clone();
	let (first_result, second_result) = tokio::join!(
		first.store_memo_candidate(invocation, implementation, Arc::from(&b"first"[..]),),
		second.store_memo_candidate(invocation, implementation, Arc::from(&b"second"[..]),),
	);
	first_result.expect("first");
	second_result.expect("second");
	let stored = storage
		.load_memo_candidate(invocation, implementation)
		.await
		.expect("load")
		.expect("candidate");
	assert!(stored.as_ref() == b"first" || stored.as_ref() == b"second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_initial_publication_reports_the_exact_winner() {
	let storage = storage("publication-race").await;
	let first_revision = revision(35);
	let second_revision = revision(36);
	for id in [first_revision, second_revision] {
		storage
			.store_record(EncodedRecord::new(
				RecordKey::Revision(id),
				id.as_bytes().as_slice(),
			))
			.await
			.expect("store revision");
	}
	let first = storage.clone();
	let second = storage.clone();
	let (first_result, second_result) = tokio::join!(
		first.compare_exchange_revision(None, first_revision),
		second.compare_exchange_revision(None, second_revision),
	);
	let first_result = first_result.expect("first publication");
	let second_result = second_result.expect("second publication");
	let winner = storage
		.current_revision()
		.await
		.expect("read publication")
		.expect("winner");
	assert!(winner == first_revision || winner == second_revision);
	assert_eq!(
		[first_result, second_result]
			.iter()
			.filter(|outcome| **outcome == PublishOutcome::Published)
			.count(),
		1
	);
	let conflict = [first_result, second_result]
		.into_iter()
		.find_map(|outcome| match outcome {
			PublishOutcome::Conflict { actual } => Some(actual),
			PublishOutcome::Published => None,
			_ => unreachable!("publish outcome is non-exhaustive"),
		})
		.expect("one conflict");
	assert_eq!(conflict, Some(winner));
}

#[tokio::test]
async fn refs_point_directly_to_trees_and_current_attaches_the_records_snapshot() {
	let storage = storage("direct-trees").await;
	let key = artifact(40);
	storage
		.store_record(EncodedRecord::new(key, &b"artifact"[..]))
		.await
		.expect("record");
	storage
		.store_memo_candidate(
			InvocationId::new([41; 32]),
			ImplementationId::new([42; 32]),
			Arc::from(&b"memo"[..]),
		)
		.await
		.expect("memo");
	let next = revision(43);
	storage
		.store_record(EncodedRecord::new(
			RecordKey::Revision(next),
			&b"manifest"[..],
		))
		.await
		.expect("revision");
	let records = resolve(&storage, storage.records_ref_name()).await;
	storage
		.compare_exchange_revision(None, next)
		.await
		.expect("publish");

	for name in [
		storage.records_ref_name(),
		storage.memos_ref_name(),
		storage.current_ref_name(),
	] {
		let id = resolve(&storage, name).await;
		let (kind, _) = storage
			.repository()
			.objects()
			.read_object(&id)
			.await
			.expect("read root");
		assert_eq!(kind, ObjectKind::Tree, "{name}");
	}
	let current = resolve(&storage, storage.current_ref_name()).await;
	assert_eq!(
		tree_entry(storage.repository(), current, "records")
			.await
			.id,
		records
	);
}

#[tokio::test]
async fn path_copy_reuses_untouched_subtrees() {
	let storage = storage("structural-sharing").await;
	let first = artifact(0x51);
	storage
		.store_record(EncodedRecord::new(first, &b"first"[..]))
		.await
		.expect("first");
	let first_root = resolve(&storage, storage.records_ref_name()).await;
	let shared_path = [
		"artifacts".to_owned(),
		hex(&[1; 32]),
		hex(&[2; 32]),
		"51".to_owned(),
	];
	let untouched = tree_at(storage.repository(), first_root, &shared_path).await;

	storage
		.store_record(EncodedRecord::new(artifact(0x52), &b"second"[..]))
		.await
		.expect("second");
	let second_root = resolve(&storage, storage.records_ref_name()).await;
	assert_ne!(first_root, second_root);
	assert_eq!(
		tree_at(storage.repository(), second_root, &shared_path).await,
		untouched
	);
}

#[tokio::test]
async fn malformed_roots_and_current_trees_are_reported_as_corruption() {
	let storage = storage("corruption").await;
	let blob = storage
		.repository()
		.write_blob(b"not a tree")
		.await
		.expect("blob");
	set_ref(&storage, storage.records_ref_name(), blob).await;
	assert!(matches!(
		storage.load_record(artifact(60)).await,
		Err(GitanaStorageError::Layout(
			LayoutError::WrongObjectKind { .. }
		))
	));

	let records = formatted_root(storage.repository()).await;
	set_ref(&storage, storage.records_ref_name(), records).await;
	let current = tree(
		storage.repository(),
		&[
			blob_entry(storage.repository(), ".format", FORMAT_BYTES).await,
			blob_entry(storage.repository(), "revision", b"short").await,
			TreeEntry {
				mode: "40000".to_owned(),
				name: "records".to_owned(),
				id: records,
			},
		],
	)
	.await;
	set_ref(&storage, storage.current_ref_name(), current).await;
	assert!(matches!(
		storage.current_revision().await,
		Err(GitanaStorageError::Layout(
			LayoutError::InvalidRevisionWidth { actual: 5 }
		))
	));
}

#[tokio::test]
async fn format_modes_and_file_directory_collisions_are_validated() {
	let storage = storage("layout-validation").await;
	let bad_format = tree(
		storage.repository(),
		&[blob_entry(storage.repository(), ".format", b"old format").await],
	)
	.await;
	set_ref(&storage, storage.records_ref_name(), bad_format).await;
	assert!(matches!(
		storage.load_record(artifact(61)).await,
		Err(GitanaStorageError::Layout(
			LayoutError::InvalidFormat { .. }
		))
	));

	let invalid_mode = tree(
		storage.repository(),
		&[
			blob_entry(storage.repository(), ".format", FORMAT_BYTES).await,
			TreeEntry {
				mode: "100755".to_owned(),
				name: "executable".to_owned(),
				id: storage.repository().write_blob(b"x").await.expect("blob"),
			},
		],
	)
	.await;
	set_ref(&storage, storage.records_ref_name(), invalid_mode).await;
	assert!(matches!(
		storage.load_record(artifact(62)).await,
		Err(GitanaStorageError::Layout(LayoutError::InvalidMode { .. }))
	));

	let collision = tree(
		storage.repository(),
		&[
			blob_entry(storage.repository(), ".format", FORMAT_BYTES).await,
			blob_entry(storage.repository(), "artifacts", b"not a directory").await,
		],
	)
	.await;
	set_ref(&storage, storage.records_ref_name(), collision).await;
	assert!(matches!(
		storage.load_record(artifact(63)).await,
		Err(GitanaStorageError::Layout(
			LayoutError::FileDirectoryCollision { .. }
		))
	));
}

#[tokio::test]
async fn current_revision_validates_its_attached_records_snapshot() {
	let storage = storage("current-snapshot-validation").await;
	let records = formatted_root(storage.repository()).await;
	let missing = revision(64);
	let current = tree(
		storage.repository(),
		&[
			blob_entry(storage.repository(), ".format", FORMAT_BYTES).await,
			blob_entry(storage.repository(), "revision", missing.as_bytes()).await,
			TreeEntry {
				mode: "40000".to_owned(),
				name: "records".to_owned(),
				id: records,
			},
		],
	)
	.await;
	set_ref(&storage, storage.current_ref_name(), current).await;
	assert!(matches!(
		storage.current_revision().await,
		Err(GitanaStorageError::Layout(
			LayoutError::MissingRevisionRecord { revision }
		)) if revision == missing
	));
}

#[tokio::test]
async fn publication_requires_the_revision_in_its_attached_records_tree() {
	let storage = storage("missing-revision").await;
	assert!(matches!(
		storage.compare_exchange_revision(None, revision(70)).await,
		Err(GitanaStorageError::Layout(
			LayoutError::MissingRevisionRecord { .. }
		))
	));

	let records = formatted_root(storage.repository()).await;
	set_ref(&storage, storage.records_ref_name(), records).await;
	assert!(matches!(
		storage.compare_exchange_revision(None, revision(70)).await,
		Err(GitanaStorageError::Layout(
			LayoutError::MissingRevisionRecord { .. }
		))
	));
}

#[tokio::test]
async fn public_storage_futures_are_send() {
	fn assert_send<T: Send>(_: T) {}
	let storage = storage("send-futures").await;
	assert_send(storage.load_record(artifact(80)));
	assert_send(storage.store_record(EncodedRecord::new(artifact(81), &b"value"[..])));
	assert_send(
		storage.load_memo_candidate(InvocationId::new([82; 32]), ImplementationId::new([83; 32])),
	);
	assert_send(storage.store_memo_candidate(
		InvocationId::new([82; 32]),
		ImplementationId::new([83; 32]),
		Arc::from(&b"memo"[..]),
	));
	assert_send(storage.current_revision());
	assert_send(storage.compare_exchange_revision(None, revision(84)));
}

async fn resolve(storage: &TestStorage, name: &str) -> ObjectId<Sha256> {
	storage
		.repository()
		.refs()
		.resolve(name)
		.await
		.expect("resolve ref")
		.expect("ref exists")
}

async fn set_ref(storage: &TestStorage, name: &str, next: ObjectId<Sha256>) {
	let expected = storage
		.repository()
		.refs()
		.resolve(name)
		.await
		.expect("resolve");
	storage
		.repository()
		.refs()
		.update_ref(name, next, expected, ReflogIntent::Skip)
		.await
		.expect("update ref");
}

async fn formatted_root(repository: &TestRepository) -> ObjectId<Sha256> {
	let marker = blob_entry(repository, ".format", FORMAT_BYTES).await;
	tree(repository, &[marker]).await
}

async fn blob_entry(repository: &TestRepository, name: &str, bytes: &[u8]) -> TreeEntry<Sha256> {
	TreeEntry {
		mode: "100644".to_owned(),
		name: name.to_owned(),
		id: repository.write_blob(bytes).await.expect("write blob"),
	}
}

async fn tree(repository: &TestRepository, entries: &[TreeEntry<Sha256>]) -> ObjectId<Sha256> {
	repository
		.objects()
		.write_object(ObjectKind::Tree, &encode_tree(entries))
		.await
		.expect("write tree")
}

async fn tree_entry(
	repository: &TestRepository,
	root: ObjectId<Sha256>,
	name: &str,
) -> TreeEntry<Sha256> {
	let (kind, bytes) = repository
		.objects()
		.read_object(&root)
		.await
		.expect("read tree");
	assert_eq!(kind, ObjectKind::Tree);
	parse_tree(&bytes)
		.expect("parse tree")
		.into_iter()
		.find(|entry| entry.name == name)
		.expect("entry")
}

async fn tree_at(
	repository: &TestRepository,
	mut root: ObjectId<Sha256>,
	path: &[String],
) -> ObjectId<Sha256> {
	for component in path {
		let entry = tree_entry(repository, root, component).await;
		assert_eq!(entry.mode, "40000");
		root = entry.id;
	}
	root
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
