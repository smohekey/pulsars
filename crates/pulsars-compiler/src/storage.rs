use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use thiserror::Error;

use crate::{
	CodecId, ContentId, ImplementationId, InvocationId, RevisionId, SchemaId, ServiceId, ValueId,
};

/// Compiler-defined identity of one immutable storage record.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum RecordKey {
	/// Encoded immutable artifact content.
	Artifact {
		/// Stable schema of the artifact kind.
		schema: SchemaId,
		/// Stable identity of the artifact's persisted representation.
		codec: CodecId,
		/// Content identity declared by the artifact value.
		content: ContentId,
	},
	/// Encoded immutable state belonging to one compiler service.
	ServiceState {
		/// Stable service identity which defines the state type.
		service: ServiceId,
		/// Stable identity of the state's persisted representation.
		codec: CodecId,
		/// Incremental identity of the encoded state value.
		value: ValueId,
	},
	/// Canonical snapshot of service-scoped dependency generations.
	DependencyGenerations {
		/// Content address of the canonical generation snapshot.
		content: ContentId,
	},
	/// Canonical semantic revision manifest.
	Revision(RevisionId),
}

/// Canonical bytes paired with their immutable compiler key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedRecord {
	key: RecordKey,
	bytes: Arc<[u8]>,
}

impl EncodedRecord {
	/// Constructs one immutable encoded record.
	#[must_use]
	pub fn new(key: RecordKey, bytes: impl Into<Arc<[u8]>>) -> Self {
		Self {
			key,
			bytes: bytes.into(),
		}
	}

	/// Returns the record's immutable compiler key.
	#[must_use]
	pub const fn key(&self) -> RecordKey {
		self.key
	}

	/// Borrows the record's canonical bytes.
	#[must_use]
	pub fn bytes(&self) -> &[u8] {
		&self.bytes
	}

	/// Consumes the record into its semantic key and shared bytes.
	#[must_use]
	pub fn into_parts(self) -> (RecordKey, Arc<[u8]>) {
		(self.key, self.bytes)
	}
}

/// Result of storing bytes under an immutable compiler key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum StoreOutcome {
	/// The key was absent and the record was stored.
	Stored,
	/// The key already contained exactly the supplied bytes.
	Unchanged,
	/// The key already contained different bytes and was not overwritten.
	Conflict,
}

/// Result of atomically publishing one semantic revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PublishOutcome {
	/// The publication slot matched `expected` and now contains the new revision.
	Published,
	/// The publication slot did not match and remains unchanged.
	Conflict {
		/// Revision observed by the failed compare-and-swap.
		actual: Option<RevisionId>,
	},
}

/// Backend-neutral persistence contract for one scoped compiler history.
///
/// Implementations expose compiler-semantic records rather than backend
/// objects, paths, or references. One `Storage` value owns one mutable
/// current-revision slot; clones may share that same attachment.
pub trait Storage: Send + Sync + 'static {
	/// Concrete adapter failure retained through compiler type erasure.
	type Error: Error + Send + Sync + 'static;

	/// Loads one optional immutable semantic record.
	fn load_record(
		&self,
		key: RecordKey,
	) -> impl Future<Output = Result<Option<Arc<[u8]>>, Self::Error>> + Send;

	/// Idempotently stores one immutable semantic record.
	fn store_record(
		&self,
		record: EncodedRecord,
	) -> impl Future<Output = Result<StoreOutcome, Self::Error>> + Send;

	/// Loads the current best durable memo candidate for one resolver invocation.
	fn load_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
	) -> impl Future<Output = Result<Option<Arc<[u8]>>, Self::Error>> + Send;

	/// Replaces the durable memo candidate for one resolver invocation.
	fn store_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
		memo: Arc<[u8]>,
	) -> impl Future<Output = Result<(), Self::Error>> + Send;

	/// Reads this attachment's current semantic revision.
	fn current_revision(
		&self,
	) -> impl Future<Output = Result<Option<RevisionId>, Self::Error>> + Send;

	/// Atomically publishes `next` when the current revision equals `expected`.
	fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> impl Future<Output = Result<PublishOutcome, Self::Error>> + Send;
}

/// Failure produced by the in-memory storage implementation.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum MemoryStorageError {
	/// A panic poisoned one of the adapter's synchronization locks.
	#[error("the in-memory compiler storage {0} lock was poisoned")]
	Poisoned(&'static str),
}

type MemoSelector = (InvocationId, ImplementationId);

#[derive(Default)]
struct MemoryPool {
	records: RwLock<HashMap<RecordKey, Arc<[u8]>>>,
	memos: RwLock<HashMap<MemoSelector, Arc<[u8]>>>,
}

#[derive(Default)]
struct MemorySlot {
	current: RwLock<Option<RevisionId>>,
}

/// In-memory implementation of the compiler storage contract.
///
/// Cloning a value shares its publication slot. [`MemoryStorage::new_history`]
/// creates a new empty slot while retaining the same immutable records and
/// memo candidates.
#[derive(Clone, Default)]
pub struct MemoryStorage {
	pool: Arc<MemoryPool>,
	slot: Arc<MemorySlot>,
}

impl MemoryStorage {
	/// Creates one empty, independently scoped in-memory history.
	#[must_use]
	pub fn new() -> Self {
		Self::default()
	}

	/// Creates a new empty publication slot sharing this adapter's record pool.
	#[must_use]
	pub fn new_history(&self) -> Self {
		Self {
			pool: self.pool.clone(),
			slot: Arc::new(MemorySlot::default()),
		}
	}
}

impl Storage for MemoryStorage {
	type Error = MemoryStorageError;

	async fn load_record(&self, key: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
		Ok(
			self
				.pool
				.records
				.read()
				.map_err(|_| MemoryStorageError::Poisoned("record"))?
				.get(&key)
				.cloned(),
		)
	}

	async fn store_record(&self, record: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
		let (key, bytes) = record.into_parts();
		let mut records = self
			.pool
			.records
			.write()
			.map_err(|_| MemoryStorageError::Poisoned("record"))?;
		Ok(match records.get(&key) {
			Some(existing) if existing.as_ref() == bytes.as_ref() => StoreOutcome::Unchanged,
			Some(_) => StoreOutcome::Conflict,
			None => {
				records.insert(key, bytes);
				StoreOutcome::Stored
			}
		})
	}

	async fn load_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
	) -> Result<Option<Arc<[u8]>>, Self::Error> {
		Ok(
			self
				.pool
				.memos
				.read()
				.map_err(|_| MemoryStorageError::Poisoned("memo"))?
				.get(&(invocation, implementation))
				.cloned(),
		)
	}

	async fn store_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
		memo: Arc<[u8]>,
	) -> Result<(), Self::Error> {
		self
			.pool
			.memos
			.write()
			.map_err(|_| MemoryStorageError::Poisoned("memo"))?
			.insert((invocation, implementation), memo);
		Ok(())
	}

	async fn current_revision(&self) -> Result<Option<RevisionId>, Self::Error> {
		Ok(
			*self
				.slot
				.current
				.read()
				.map_err(|_| MemoryStorageError::Poisoned("publication"))?,
		)
	}

	async fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> Result<PublishOutcome, Self::Error> {
		let mut current = self
			.slot
			.current
			.write()
			.map_err(|_| MemoryStorageError::Poisoned("publication"))?;
		if *current == expected {
			*current = Some(next);
			Ok(PublishOutcome::Published)
		} else {
			Ok(PublishOutcome::Conflict { actual: *current })
		}
	}
}

/// Compiler-detected corruption in one durable semantic record.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StorageCorruption {
	/// A published or manifest-referenced immutable record was absent.
	#[error("required storage record {key:?} is missing")]
	MissingRecord {
		/// Semantic key which was required by durable compiler state.
		key: RecordKey,
	},
	/// An immutable semantic key already contained different bytes.
	#[error("immutable storage record {key:?} conflicts with its canonical bytes")]
	ConflictingRecord {
		/// Semantic key whose existing bytes differed.
		key: RecordKey,
	},
	/// Stored bytes could not be decoded by the codec named in their key.
	#[error("storage record {key:?} could not be decoded: {source}")]
	Decode {
		/// Semantic key whose bytes were decoded.
		key: RecordKey,
		/// Concrete codec failure.
		#[source]
		source: Box<dyn Error + Send + Sync + 'static>,
	},
	/// A decoded artifact did not reconstruct the content named by its key.
	#[error(
		"artifact record {key:?} reconstructed content {actual} instead of its declared content"
	)]
	ArtifactContentMismatch {
		/// Semantic artifact key being validated.
		key: RecordKey,
		/// Content identity reconstructed from the stored bytes.
		actual: ContentId,
	},
	/// Dependency-generation bytes did not match the content named by their key.
	#[error(
		"dependency-generation record {key:?} has content {actual} \
		 instead of its declared content"
	)]
	DependencyGenerationContentMismatch {
		/// Semantic dependency-generation key being validated.
		key: RecordKey,
		/// Content identity reconstructed from the stored bytes.
		actual: ContentId,
	},
	/// A decoded service state did not reconstruct the value named by its key.
	#[error(
		"service-state record {key:?} reconstructed value {actual} instead of its declared value"
	)]
	ServiceStateValueMismatch {
		/// Semantic service-state key being validated.
		key: RecordKey,
		/// Value identity reconstructed from the stored bytes.
		actual: ValueId,
	},
	/// Stored bytes decode successfully but are not the codec's canonical encoding.
	#[error("storage record {key:?} uses a non-canonical encoding")]
	NonCanonicalEncoding {
		/// Semantic key whose bytes were not canonical.
		key: RecordKey,
	},
	/// Canonical manifest bytes do not have the revision identity used to address them.
	#[error("revision record declares {expected} but its canonical bytes identify {actual}")]
	RevisionIdentityMismatch {
		/// Revision identity used to address the manifest.
		expected: RevisionId,
		/// Revision identity reconstructed from the manifest bytes.
		actual: RevisionId,
	},
}

/// Cloneable contextual error produced by storage access or record validation.
#[derive(Clone)]
pub struct StorageError(Arc<anyhow::Error>);

impl StorageError {
	/// Returns true when this error chain contains `E`.
	#[must_use]
	pub fn is<E>(&self) -> bool
	where
		E: Error + Send + Sync + 'static,
	{
		self.downcast_ref::<E>().is_some()
	}

	/// Finds a concrete error in this error's chain.
	#[must_use]
	pub fn downcast_ref<E>(&self) -> Option<&E>
	where
		E: Error + Send + Sync + 'static,
	{
		self.chain().find_map(|error| error.downcast_ref::<E>())
	}

	/// Iterates from the storage-operation context to the root cause.
	pub fn chain(&self) -> anyhow::Chain<'_> {
		self.0.chain()
	}

	#[allow(
		dead_code,
		reason = "used by the private adapter before compiler integration consumes it"
	)]
	fn adapter<E>(context: String, error: E) -> Self
	where
		E: Error + Send + Sync + 'static,
	{
		Self(Arc::new(anyhow::Error::new(error).context(context)))
	}

	pub(crate) fn corruption(corruption: StorageCorruption) -> Self {
		Self(Arc::new(anyhow::Error::new(corruption)))
	}

	pub(crate) fn protocol(message: impl fmt::Display + fmt::Debug + Send + Sync + 'static) -> Self {
		Self(Arc::new(anyhow::Error::msg(message)))
	}
}

impl fmt::Debug for StorageError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.0, formatter)
	}
}

impl fmt::Display for StorageError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(&self.0, formatter)
	}
}

impl Error for StorageError {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		Some(self.0.as_ref().as_ref())
	}
}

type StorageFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, StorageError>> + Send + 'a>>;

pub(crate) trait ErasedStorage: Send + Sync {
	fn load_record(&self, key: RecordKey) -> StorageFuture<'_, Option<Arc<[u8]>>>;

	fn store_record(&self, record: EncodedRecord) -> StorageFuture<'_, StoreOutcome>;

	fn load_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
	) -> StorageFuture<'_, Option<Arc<[u8]>>>;

	fn store_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
		memo: Arc<[u8]>,
	) -> StorageFuture<'_, ()>;

	fn current_revision(&self) -> StorageFuture<'_, Option<RevisionId>>;

	fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> StorageFuture<'_, PublishOutcome>;
}

struct StorageAdapter<S> {
	storage: S,
}

impl<S: Storage> ErasedStorage for StorageAdapter<S> {
	fn load_record(&self, key: RecordKey) -> StorageFuture<'_, Option<Arc<[u8]>>> {
		let future = self.storage.load_record(key);
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					format!("loading immutable compiler record {key:?} failed"),
					error,
				)
			})
		})
	}

	fn store_record(&self, record: EncodedRecord) -> StorageFuture<'_, StoreOutcome> {
		let key = record.key();
		let future = self.storage.store_record(record);
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					format!("storing immutable compiler record {key:?} failed"),
					error,
				)
			})
		})
	}

	fn load_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
	) -> StorageFuture<'_, Option<Arc<[u8]>>> {
		let future = self.storage.load_memo_candidate(invocation, implementation);
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					format!(
						"loading compiler memo candidate for invocation {invocation} \
						 and implementation {implementation} failed"
					),
					error,
				)
			})
		})
	}

	fn store_memo_candidate(
		&self,
		invocation: InvocationId,
		implementation: ImplementationId,
		memo: Arc<[u8]>,
	) -> StorageFuture<'_, ()> {
		let future = self
			.storage
			.store_memo_candidate(invocation, implementation, memo);
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					format!(
						"storing compiler memo candidate for invocation {invocation} \
						 and implementation {implementation} failed"
					),
					error,
				)
			})
		})
	}

	fn current_revision(&self) -> StorageFuture<'_, Option<RevisionId>> {
		let future = self.storage.current_revision();
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					"reading the current compiler revision failed".to_owned(),
					error,
				)
			})
		})
	}

	fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> StorageFuture<'_, PublishOutcome> {
		let future = self.storage.compare_exchange_revision(expected, next);
		Box::pin(async move {
			future.await.map_err(|error| {
				StorageError::adapter(
					format!(
						"publishing compiler revision {next} from expected revision \
						 {expected:?} failed"
					),
					error,
				)
			})
		})
	}
}

pub(crate) fn erase_storage<S: Storage>(storage: S) -> Arc<dyn ErasedStorage> {
	Arc::new(StorageAdapter { storage })
}

#[cfg(test)]
mod tests {
	use std::future::Future;
	use std::pin::pin;
	use std::sync::Arc;
	use std::task::{Context, Poll, Waker};

	use thiserror::Error;

	use super::{
		erase_storage, EncodedRecord, MemoryStorage, PublishOutcome, RecordKey, Storage, StoreOutcome,
	};
	use crate::{
		CodecId, ContentId, ImplementationId, InvocationId, RevisionId, SchemaId, ServiceId, ValueId,
	};

	fn block_on<F: Future>(future: F) -> F::Output {
		let mut future = pin!(future);
		let waker = Waker::noop();
		let mut context = Context::from_waker(waker);
		loop {
			match future.as_mut().poll(&mut context) {
				Poll::Ready(output) => return output,
				Poll::Pending => std::thread::yield_now(),
			}
		}
	}

	fn artifact_key() -> RecordKey {
		artifact_key_with_codec(CodecId::new([13; 32]))
	}

	fn artifact_key_with_codec(codec: CodecId) -> RecordKey {
		RecordKey::Artifact {
			schema: SchemaId::new([1; 32]),
			codec,
			content: ContentId::new([2; 32]),
		}
	}

	#[test]
	fn immutable_records_are_absent_idempotent_and_conflict_safe() {
		let storage = MemoryStorage::new();
		let key = artifact_key();

		assert_eq!(
			block_on(storage.load_record(key)).expect("record store should remain available"),
			None,
		);
		assert_eq!(
			block_on(storage.store_record(EncodedRecord::new(key, &b"first"[..])))
				.expect("record store should remain available"),
			StoreOutcome::Stored,
		);
		assert_eq!(
			block_on(storage.store_record(EncodedRecord::new(key, &b"first"[..])))
				.expect("record store should remain available"),
			StoreOutcome::Unchanged,
		);
		assert_eq!(
			block_on(storage.store_record(EncodedRecord::new(key, &b"second"[..])))
				.expect("record store should remain available"),
			StoreOutcome::Conflict,
		);
		assert_eq!(
			block_on(storage.load_record(key))
				.expect("record store should remain available")
				.expect("stored record should be present")
				.as_ref(),
			b"first",
		);
	}

	#[test]
	fn codec_versions_address_distinct_immutable_records() {
		let storage = MemoryStorage::new();
		let first = artifact_key_with_codec(CodecId::new([13; 32]));
		let second = artifact_key_with_codec(CodecId::new([14; 32]));

		assert_eq!(
			block_on(storage.store_record(EncodedRecord::new(first, &b"first"[..])))
				.expect("record store should remain available"),
			StoreOutcome::Stored,
		);
		assert_eq!(
			block_on(storage.store_record(EncodedRecord::new(second, &b"second"[..])))
				.expect("record store should remain available"),
			StoreOutcome::Stored,
		);
		assert_eq!(
			block_on(storage.load_record(first))
				.expect("record store should remain available")
				.expect("first codec record should be present")
				.as_ref(),
			b"first",
		);
		assert_eq!(
			block_on(storage.load_record(second))
				.expect("record store should remain available")
				.expect("second codec record should be present")
				.as_ref(),
			b"second",
		);
	}

	#[test]
	fn semantic_record_families_are_distinct() {
		let storage = MemoryStorage::new();
		let records = [
			EncodedRecord::new(artifact_key(), &b"artifact"[..]),
			EncodedRecord::new(
				RecordKey::ServiceState {
					service: ServiceId::new([3; 32]),
					codec: CodecId::new([15; 32]),
					value: ValueId::new([4; 32]),
				},
				&b"state"[..],
			),
			EncodedRecord::new(
				RecordKey::DependencyGenerations {
					content: ContentId::new([9; 32]),
				},
				&b"generations"[..],
			),
			EncodedRecord::new(
				RecordKey::Revision(RevisionId::new([5; 32])),
				&b"revision"[..],
			),
		];

		for record in records.iter().cloned() {
			assert_eq!(
				block_on(storage.store_record(record)).expect("record store should remain available"),
				StoreOutcome::Stored,
			);
		}
		for record in records {
			assert_eq!(
				block_on(storage.load_record(record.key()))
					.expect("record store should remain available")
					.expect("stored record should be present")
					.as_ref(),
				record.bytes(),
			);
		}
	}

	#[test]
	fn memo_candidate_selection_is_replaceable() {
		let storage = MemoryStorage::new();
		let invocation = InvocationId::new([6; 32]);
		let implementation = ImplementationId::new([7; 32]);

		assert_eq!(
			block_on(storage.load_memo_candidate(invocation, implementation))
				.expect("memo store should remain available"),
			None,
		);
		block_on(storage.store_memo_candidate(invocation, implementation, Arc::from(&b"first"[..])))
			.expect("memo store should remain available");
		block_on(storage.store_memo_candidate(invocation, implementation, Arc::from(&b"second"[..])))
			.expect("memo store should remain available");

		assert_eq!(
			block_on(storage.load_memo_candidate(invocation, implementation))
				.expect("memo store should remain available")
				.expect("memo candidate should be present")
				.as_ref(),
			b"second",
		);
	}

	#[test]
	fn publication_is_an_exact_compare_and_swap() {
		let storage = MemoryStorage::new();
		let first = RevisionId::new([8; 32]);
		let second = RevisionId::new([9; 32]);

		assert_eq!(
			block_on(storage.current_revision()).expect("publication slot should remain available"),
			None,
		);
		assert_eq!(
			block_on(storage.compare_exchange_revision(Some(first), second))
				.expect("publication slot should remain available"),
			PublishOutcome::Conflict { actual: None },
		);
		assert_eq!(
			block_on(storage.compare_exchange_revision(None, first))
				.expect("publication slot should remain available"),
			PublishOutcome::Published,
		);
		assert_eq!(
			block_on(storage.compare_exchange_revision(None, second))
				.expect("publication slot should remain available"),
			PublishOutcome::Conflict {
				actual: Some(first),
			},
		);
		assert_eq!(
			block_on(storage.compare_exchange_revision(Some(first), second))
				.expect("publication slot should remain available"),
			PublishOutcome::Published,
		);
		assert_eq!(
			block_on(storage.current_revision()).expect("publication slot should remain available"),
			Some(second),
		);
	}

	#[test]
	fn clones_share_a_history_and_new_histories_share_only_the_record_pool() {
		let storage = MemoryStorage::new();
		let clone = storage.clone();
		let other_history = storage.new_history();
		let revision = RevisionId::new([10; 32]);
		let key = artifact_key();
		let invocation = InvocationId::new([11; 32]);
		let implementation = ImplementationId::new([12; 32]);

		block_on(storage.store_record(EncodedRecord::new(key, &b"shared"[..])))
			.expect("record store should remain available");
		block_on(storage.store_memo_candidate(invocation, implementation, Arc::from(&b"memo"[..])))
			.expect("memo store should remain available");
		block_on(storage.compare_exchange_revision(None, revision))
			.expect("publication slot should remain available");

		assert_eq!(
			block_on(clone.current_revision()).expect("publication slot should remain available"),
			Some(revision),
		);
		assert_eq!(
			block_on(other_history.current_revision()).expect("publication slot should remain available"),
			None,
		);
		assert_eq!(
			block_on(other_history.load_record(key))
				.expect("record store should remain available")
				.expect("shared record should be present")
				.as_ref(),
			b"shared",
		);
		assert_eq!(
			block_on(other_history.load_memo_candidate(invocation, implementation))
				.expect("memo store should remain available")
				.expect("shared memo should be present")
				.as_ref(),
			b"memo",
		);
	}

	#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
	#[error("test storage failed")]
	struct TestStorageError;

	struct FailingStorage;

	impl Storage for FailingStorage {
		type Error = TestStorageError;

		async fn load_record(&self, _: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
			Err(TestStorageError)
		}

		async fn store_record(&self, _: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
			Err(TestStorageError)
		}

		async fn load_memo_candidate(
			&self,
			_: InvocationId,
			_: ImplementationId,
		) -> Result<Option<Arc<[u8]>>, Self::Error> {
			Err(TestStorageError)
		}

		async fn store_memo_candidate(
			&self,
			_: InvocationId,
			_: ImplementationId,
			_: Arc<[u8]>,
		) -> Result<(), Self::Error> {
			Err(TestStorageError)
		}

		async fn current_revision(&self) -> Result<Option<RevisionId>, Self::Error> {
			Err(TestStorageError)
		}

		async fn compare_exchange_revision(
			&self,
			_: Option<RevisionId>,
			_: RevisionId,
		) -> Result<PublishOutcome, Self::Error> {
			Err(TestStorageError)
		}
	}

	#[test]
	fn private_erasure_preserves_concrete_adapter_errors_and_context() {
		let storage = erase_storage(FailingStorage);
		let error = block_on(storage.load_record(artifact_key()))
			.expect_err("failing adapter should return an erased error");

		assert!(error.is::<TestStorageError>());
		assert_eq!(
			error.downcast_ref::<TestStorageError>(),
			Some(&TestStorageError)
		);
		assert!(error
			.to_string()
			.contains("loading immutable compiler record"));
		assert!(error
			.chain()
			.any(|cause| cause.to_string() == "test storage failed"));
	}
}
