use std::any::{type_name, TypeId};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};

use thiserror::Error;

use crate::{
	execution::{ContentStore, ErasedResolver, ErasedValue, ResolutionMemoCache, TypedResolver},
	memo_cache::{MemoCache, DEFAULT_MEMO_BUDGET},
	revision::{
		decode_generation_record, decode_revision_record, ErasedServiceState, ErasedServiceStateCodec,
		Revision, RevisionManifest,
	},
	stats::ActivityCounters,
	storage::{erase_storage, ErasedStorage},
	writer_gate::WriterGate,
	CodecId, CompilerActivity, CompilerStats, ImplementationId, InputValue, MemoryStorage,
	OutputValue, PublishOutcome, Query, QueryId, QueryShape, RecordKey, Resolver, RevisionId,
	Service, ServiceId, Storage, StorageCorruption, StorageError, StoreOutcome,
};

type BoxError = Box<dyn Error + Send + Sync + 'static>;

/// Durable resolver implementation declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolverImplementation {
	/// Reuse is limited to this compiler process.
	Ephemeral,
	/// Durable identity is derived from a caller-maintained numeric version.
	Version(u64),
	/// Durable identity is derived from generated or externally computed bytes.
	Fingerprint([u8; 32]),
}

impl ResolverImplementation {
	/// Returns the durable identity, or `None` for an ephemeral implementation.
	#[must_use]
	pub fn id(self, query: QueryId) -> Option<ImplementationId> {
		match self {
			Self::Ephemeral => None,
			Self::Version(version) => Some(ImplementationId::version(query, version)),
			Self::Fingerprint(fingerprint) => Some(ImplementationId::fingerprint(query, fingerprint)),
		}
	}
}

/// Error returned while constructing a compiler from a [`CompilerBuilder`].
#[derive(Debug, Error)]
pub enum BuildError {
	/// This single-use builder has already attempted a build.
	#[error("compiler builder has already been consumed")]
	AlreadyBuilt,

	/// One concrete service type was registered more than once.
	#[error("compiler service `{service}` is registered more than once")]
	DuplicateService {
		/// Diagnostic-only Rust service type name.
		service: &'static str,
	},

	/// Two concrete service types declared the same durable service identity.
	#[error("service identity {service_id} is declared by both `{first}` and `{duplicate}`")]
	DuplicateServiceId {
		/// Conflicting durable service identity.
		service_id: ServiceId,
		/// First process-local Rust service type name.
		first: &'static str,
		/// Duplicate process-local Rust service type name.
		duplicate: &'static str,
	},

	/// More than one resolver was registered for an exact query shape.
	#[error("query {query} has multiple resolvers (`{first}` and `{duplicate}`)")]
	DuplicateResolver {
		/// Durable exact query-shape identity.
		query: QueryId,
		/// Diagnostic-only first resolver type name.
		first: &'static str,
		/// Diagnostic-only duplicate resolver type name.
		duplicate: &'static str,
	},

	/// A service constructor failed.
	#[error("compiler service `{service}` failed to construct: {source}")]
	Service {
		/// Diagnostic-only Rust service type name.
		service: &'static str,
		/// Preserved concrete service error.
		#[source]
		source: BoxError,
	},

	/// The attached history could not create or open a compatible revision.
	#[error("compiler history initialization failed: {source}")]
	History {
		/// Storage or compatibility failure.
		#[from]
		#[source]
		source: HistoryError,
	},
}

/// A stored compiler history is incompatible with the current definition.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum HistoryCompatibilityError {
	/// Stored history contains a service absent from this compiler definition.
	#[error("stored compiler service {service_id} is not registered")]
	StoredServiceNotRegistered {
		/// Durable service identity present in the stored manifest.
		service_id: ServiceId,
	},

	/// This compiler definition contains a service absent from stored history.
	#[error("registered compiler service `{service}` ({service_id}) is absent from stored history")]
	RegisteredServiceNotStored {
		/// Durable service identity absent from the stored manifest.
		service_id: ServiceId,
		/// Diagnostic-only Rust service type name.
		service: &'static str,
	},

	/// Stored service state uses a codec unsupported by its current registration.
	#[error(
		"stored compiler service {service_id} uses state codec {stored}, \
		 but the registered service uses {registered}"
	)]
	ServiceStateCodecMismatch {
		/// Durable service whose state representation changed.
		service_id: ServiceId,
		/// Codec named by the stored manifest.
		stored: CodecId,
		/// Codec supported by the registered service.
		registered: CodecId,
	},
}

/// Failure while creating, loading, validating, or accepting compiler history.
#[derive(Clone, Debug, Error)]
#[non_exhaustive]
pub enum HistoryError {
	/// Backend access or durable-record validation failed.
	#[error(transparent)]
	Storage(#[from] StorageError),

	/// Stored history is valid but incompatible with this compiler definition.
	#[error(transparent)]
	Compatibility(#[from] HistoryCompatibilityError),
}

/// Result of synchronizing a compiler with its attached history.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RefreshOutcome {
	/// The local compiler already used the history's published revision.
	Unchanged {
		/// Revision which remains current.
		current: RevisionId,
	},

	/// A different published revision was loaded and installed.
	Updated {
		/// Revision which was current before synchronization.
		previous: RevisionId,
		/// Revision installed by synchronization.
		current: RevisionId,
	},
}

/// Mutable, single-use definition of one compiler instance.
pub struct CompilerBuilder {
	state: Option<BuilderState>,
}

impl CompilerBuilder {
	/// Creates an empty compiler definition.
	#[must_use]
	pub fn new() -> Self {
		Self {
			state: Some(BuilderState::default()),
		}
	}

	/// Registers one typed service using `config` or its default configuration.
	pub fn service<S>(&mut self, config: Option<S::Config>) -> &mut Self
	where
		S: Service,
	{
		self
			.state_mut()
			.services
			.push(Box::new(ServiceFactory::<S> {
				config: config.unwrap_or_default(),
			}));
		self
	}

	/// Attaches one scoped durable history to this compiler.
	pub fn storage<S>(&mut self, storage: S) -> &mut Self
	where
		S: Storage,
	{
		self.state_mut().storage = erase_storage(storage);
		self
	}

	/// Sets the compiler-wide estimated-byte budget for completed in-memory memos.
	///
	/// The default is 64 MiB. Zero retains no completed idle memos, without
	/// disabling concurrent in-flight sharing or durable candidate reuse.
	pub fn memo_budget(&mut self, bytes: usize) -> &mut Self {
		self.state_mut().memo_budget = bytes;
		self
	}

	/// Registers one ordinary async function as the resolver for its inferred shape.
	pub fn resolver<I, O, R>(&mut self, resolver: R) -> ResolverRegistration<'_, I, O>
	where
		I: InputValue,
		O: OutputValue,
		R: Resolver<Query<I, O>>,
	{
		let definitions = &mut self.state_mut().resolvers;
		definitions.push(ResolverDefinition {
			query_id: Query::<I, O>::QUERY_ID,
			resolver_name: type_name::<R>(),
			implementation: ResolverImplementation::Ephemeral,
			resolver: Arc::new(TypedResolver::<R, Query<I, O>>::new(resolver)),
		});
		ResolverRegistration {
			definition: definitions.last_mut().expect("resolver was just appended"),
			marker: PhantomData,
		}
	}

	/// Builds a fully configured compiler and opens or creates its stored revision.
	pub fn build(
		&mut self,
	) -> impl Future<Output = Result<Compiler, BuildError>> + Send + use<> + 'static {
		let prepared = self.prepare();
		async move { prepared?.finish().await }
	}

	fn prepare(&mut self) -> Result<PreparedCompiler, BuildError> {
		let state = self.state.take().ok_or(BuildError::AlreadyBuilt)?;
		state.validate()?;
		let memo_cache = Arc::new(MemoCache::new(state.memo_budget));

		let resolvers = state
			.resolvers
			.into_iter()
			.map(|definition| {
				(
					definition.query_id,
					ResolverEntry {
						implementation: definition.implementation,
						resolver: definition.resolver,
					},
				)
			})
			.collect();

		let inner = Arc::new(CompilerInner {
			ready: AtomicBool::new(false),
			services: OnceLock::new(),
			service_state_codecs: OnceLock::new(),
			current: OnceLock::new(),
			writer: WriterGate::default(),
			resolvers,
			contents: ContentStore::default(),
			memo_cache,
			stats: ActivityCounters::default(),
			storage: state.storage,
		});
		let weak = WeakCompiler {
			inner: Arc::downgrade(&inner),
		};

		let mut services = HashMap::new();
		let mut service_state_codecs = BTreeMap::new();
		let mut service_states = Vec::new();
		for factory in state.services {
			let service_name = factory.service_name();
			let created = factory
				.create(weak.clone())
				.map_err(|source| BuildError::Service {
					service: service_name,
					source,
				})?;
			services.insert(created.service_type, created.runtime);
			service_state_codecs.insert(created.state_codec.service_id(), created.state_codec);
			service_states.push(created.state);
		}

		assert!(
			inner.services.set(services).is_ok(),
			"service registry is initialized exactly once",
		);
		assert!(
			inner.service_state_codecs.set(service_state_codecs).is_ok(),
			"service state codec registry is initialized exactly once",
		);
		let initial = Revision::initial(service_states, inner.memo_cache.clone());
		Ok(PreparedCompiler {
			compiler: Compiler { inner },
			initial,
		})
	}

	fn state_mut(&mut self) -> &mut BuilderState {
		self
			.state
			.as_mut()
			.expect("compiler builder has already been consumed")
	}
}

struct PreparedCompiler {
	compiler: Compiler,
	initial: Arc<Revision>,
}

impl PreparedCompiler {
	async fn finish(self) -> Result<Compiler, BuildError> {
		let current = self.compiler.stored_revision_id().await?;
		let revision = match current {
			Some(revision) => self.compiler.load_revision(revision).await?,
			None => self.create_initial_revision().await?,
		};
		assert!(
			self
				.compiler
				.inner
				.current
				.set(RwLock::new(revision))
				.is_ok(),
			"initial compiler revision is initialized exactly once",
		);
		self.compiler.inner.ready.store(true, Ordering::Release);
		Ok(self.compiler)
	}

	async fn create_initial_revision(&self) -> Result<Arc<Revision>, BuildError> {
		self.compiler.store_revision(&self.initial).await?;
		match self
			.compiler
			.compare_exchange_revision(None, self.initial.id())
			.await?
		{
			PublishOutcome::Published => Ok(self.initial.clone()),
			PublishOutcome::Conflict {
				actual: Some(revision),
			} => Ok(self.compiler.load_revision(revision).await?),
			PublishOutcome::Conflict { actual: None } => Err(
				HistoryError::from(StorageError::protocol(
					"storage rejected initial revision publication while reporting the expected \
				 empty publication slot",
				))
				.into(),
			),
		}
	}
}

impl Default for CompilerBuilder {
	fn default() -> Self {
		Self::new()
	}
}

/// Contextual configuration of one registered resolver implementation.
pub struct ResolverRegistration<'a, I: InputValue, O: OutputValue> {
	definition: &'a mut ResolverDefinition,
	marker: PhantomData<fn(I) -> O>,
}

impl<I: InputValue, O: OutputValue> ResolverRegistration<'_, I, O> {
	/// Opts this resolver into durable reuse using a numeric version.
	pub fn version(self, version: u64) {
		self.definition.implementation = ResolverImplementation::Version(version);
	}

	/// Opts this resolver into durable reuse using generated fingerprint bytes.
	pub fn fingerprint(self, fingerprint: [u8; 32]) {
		self.definition.implementation = ResolverImplementation::Fingerprint(fingerprint);
	}
}

/// Immutable, shareable compiler configuration shell.
#[derive(Clone)]
pub struct Compiler {
	pub(crate) inner: Arc<CompilerInner>,
}

impl Compiler {
	/// Creates a compiler builder.
	#[must_use]
	pub fn builder() -> CompilerBuilder {
		CompilerBuilder::new()
	}

	/// Returns a cloned runtime service when that service was configured.
	#[must_use]
	pub fn service<S: Service>(&self) -> Option<Arc<S>> {
		self
			.inner
			.services
			.get()?
			.get(&TypeId::of::<S>())?
			.clone()
			.downcast()
			.ok()
	}

	/// Returns true when one resolver exists for this exact query shape.
	#[must_use]
	pub fn has_resolver<Q: QueryShape>(&self) -> bool {
		self.inner.resolvers.contains_key(&Q::QUERY_ID)
	}

	/// Returns the registered implementation declaration for an exact query shape.
	#[must_use]
	pub fn resolver_implementation<Q: QueryShape>(&self) -> Option<ResolverImplementation> {
		self
			.inner
			.resolvers
			.get(&Q::QUERY_ID)
			.map(|entry| entry.implementation)
	}

	/// Returns the number of configured services.
	#[must_use]
	pub fn service_count(&self) -> usize {
		self.inner.services.get().map_or(0, HashMap::len)
	}

	/// Returns the number of configured resolvers.
	#[must_use]
	pub fn resolver_count(&self) -> usize {
		self.inner.resolvers.len()
	}

	/// Observes cumulative operational activity and current process-local retention.
	///
	/// Statistics never participate in semantic revision identity or dependency
	/// tracking. Each usage group is internally coherent, while compilation may
	/// progress between sampling different subsystems.
	#[must_use]
	pub fn stats(&self) -> CompilerStats {
		let (resolution, durable) = self.inner.stats.snapshot();
		let (memo_activity, memo) = self.inner.memo_cache.stats();
		let (content_activity, content, recipes) = self.inner.contents.stats();
		CompilerStats {
			activity: CompilerActivity {
				resolution,
				memo: memo_activity,
				content: content_activity,
				durable,
			},
			memo,
			content,
			recipes,
		}
	}

	/// Returns the storage-neutral identity of the current semantic revision.
	#[must_use]
	pub fn revision_id(&self) -> RevisionId {
		self.current_revision().id()
	}

	/// Synchronizes this compiler with its attached history's published revision.
	///
	/// Existing read scopes retain their pinned revision. If loading or
	/// validating a different published revision fails, the local revision is
	/// left unchanged.
	pub async fn refresh(&self) -> Result<RefreshOutcome, HistoryError> {
		let _writer = self.inner.writer.acquire().await;
		let (_, outcome) = self.refresh_under_writer().await?;
		Ok(outcome)
	}

	pub(crate) async fn stored_revision_id(&self) -> Result<Option<RevisionId>, HistoryError> {
		Ok(self.inner.storage.current_revision().await?)
	}

	pub(crate) async fn refresh_under_writer(
		&self,
	) -> Result<(Arc<Revision>, RefreshOutcome), HistoryError> {
		let local = self.current_revision();
		let Some(stored) = self.stored_revision_id().await? else {
			return Err(
				StorageError::protocol(
					"compiler history lost its published revision during synchronization",
				)
				.into(),
			);
		};
		if stored == local.id() {
			return Ok((local, RefreshOutcome::Unchanged { current: stored }));
		}

		let revision = self.load_revision(stored).await?;
		let outcome = RefreshOutcome::Updated {
			previous: local.id(),
			current: stored,
		};
		self.install_revision(revision.clone());
		Ok((revision, outcome))
	}

	pub(crate) async fn store_revision(&self, revision: &Revision) -> Result<(), HistoryError> {
		for record in revision.records() {
			let key = record.key();
			if self.inner.storage.store_record(record).await? == StoreOutcome::Conflict {
				return Err(StorageError::corruption(StorageCorruption::ConflictingRecord { key }).into());
			}
		}
		Ok(())
	}

	pub(crate) async fn compare_exchange_revision(
		&self,
		expected: Option<RevisionId>,
		next: RevisionId,
	) -> Result<PublishOutcome, HistoryError> {
		Ok(
			self
				.inner
				.storage
				.compare_exchange_revision(expected, next)
				.await?,
		)
	}

	pub(crate) async fn load_revision(
		&self,
		revision: RevisionId,
	) -> Result<Arc<Revision>, HistoryError> {
		let key = RecordKey::Revision(revision);
		let bytes = self.load_required_record(key).await?;
		let manifest = decode_revision_record(revision, &bytes)?;
		self.validate_manifest(&manifest)?;

		let codecs = self
			.inner
			.service_state_codecs
			.get()
			.expect("prepared compiler has a sealed state codec registry");
		let mut states = HashMap::new();
		let mut generations = HashMap::new();
		for service in manifest.services() {
			let key = RecordKey::ServiceState {
				service: service.service,
				codec: service.state_codec,
				value: service.state_value,
			};
			let bytes = self.load_required_record(key).await?;
			let state = codecs
				.get(&service.service)
				.expect("compatible manifest service has a registered codec")
				.decode(service.state_value, &bytes)?;
			states.insert(service.service, state);

			if let std::collections::hash_map::Entry::Vacant(entry) =
				generations.entry(service.generation_snapshot)
			{
				let key = RecordKey::DependencyGenerations {
					content: service.generation_snapshot,
				};
				let bytes = self.load_required_record(key).await?;
				let snapshot =
					decode_generation_record(service.generation_snapshot, manifest.sequence(), &bytes)?;
				entry.insert(Arc::new(snapshot));
			}
		}

		let hydrated = Revision::hydrate(manifest, states, generations, self.inner.memo_cache.clone());
		assert_eq!(
			hydrated.id(),
			revision,
			"validated canonical manifest reconstructs its addressed revision",
		);
		Ok(hydrated)
	}

	async fn load_required_record(&self, key: RecordKey) -> Result<Arc<[u8]>, HistoryError> {
		self
			.inner
			.storage
			.load_record(key)
			.await?
			.ok_or_else(|| StorageError::corruption(StorageCorruption::MissingRecord { key }).into())
	}

	fn validate_manifest(
		&self,
		manifest: &RevisionManifest,
	) -> Result<(), HistoryCompatibilityError> {
		let codecs = self
			.inner
			.service_state_codecs
			.get()
			.expect("prepared compiler has a sealed state codec registry");
		let mut stored = BTreeSet::new();
		for service in manifest.services() {
			stored.insert(service.service);
			let Some(codec) = codecs.get(&service.service) else {
				return Err(HistoryCompatibilityError::StoredServiceNotRegistered {
					service_id: service.service,
				});
			};
			if service.state_codec != codec.codec_id() {
				return Err(HistoryCompatibilityError::ServiceStateCodecMismatch {
					service_id: service.service,
					stored: service.state_codec,
					registered: codec.codec_id(),
				});
			}
		}
		for codec in codecs.values() {
			if !stored.contains(&codec.service_id()) {
				return Err(HistoryCompatibilityError::RegisteredServiceNotStored {
					service_id: codec.service_id(),
					service: codec.service_name(),
				});
			}
		}
		Ok(())
	}

	pub(crate) fn current_revision(&self) -> Arc<Revision> {
		self
			.inner
			.current
			.get()
			.expect("a completed compiler has an initial revision")
			.read()
			.unwrap_or_else(std::sync::PoisonError::into_inner)
			.clone()
	}

	pub(crate) fn install_revision(&self, revision: Arc<Revision>) {
		*self
			.inner
			.current
			.get()
			.expect("a completed compiler has an initial revision")
			.write()
			.unwrap_or_else(std::sync::PoisonError::into_inner) = revision;
	}

	#[cfg(test)]
	fn service_state<S: Service>(&self) -> Option<Arc<S::State>> {
		self.current_revision().state::<S>()
	}

	#[cfg(test)]
	fn service_state_codec<S: Service>(&self) -> Option<ErasedServiceStateCodec> {
		self
			.inner
			.service_state_codecs
			.get()?
			.get(&S::SERVICE_ID)
			.copied()
	}
}

/// Non-owning compiler handle retained by compiler-owned services.
#[derive(Clone)]
pub struct WeakCompiler {
	inner: Weak<CompilerInner>,
}

impl WeakCompiler {
	/// Upgrades only after the compiler has completed construction.
	#[must_use]
	pub fn upgrade(&self) -> Option<Compiler> {
		let inner = self.inner.upgrade()?;
		inner
			.ready
			.load(Ordering::Acquire)
			.then_some(Compiler { inner })
	}
}

pub(crate) struct CompilerInner {
	ready: AtomicBool,
	services: OnceLock<HashMap<TypeId, Arc<ErasedValue>>>,
	pub(crate) service_state_codecs: OnceLock<BTreeMap<ServiceId, ErasedServiceStateCodec>>,
	pub(crate) current: OnceLock<RwLock<Arc<Revision>>>,
	pub(crate) writer: WriterGate,
	pub(crate) resolvers: HashMap<QueryId, ResolverEntry>,
	pub(crate) contents: ContentStore,
	pub(crate) storage: Arc<dyn ErasedStorage>,
	pub(crate) memo_cache: Arc<ResolutionMemoCache>,
	pub(crate) stats: ActivityCounters,
}

pub(crate) struct ResolverEntry {
	pub(crate) implementation: ResolverImplementation,
	pub(crate) resolver: Arc<dyn ErasedResolver>,
}

struct BuilderState {
	services: Vec<Box<dyn ErasedServiceFactory>>,
	resolvers: Vec<ResolverDefinition>,
	storage: Arc<dyn ErasedStorage>,
	memo_budget: usize,
}

impl Default for BuilderState {
	fn default() -> Self {
		Self {
			services: Vec::new(),
			resolvers: Vec::new(),
			storage: erase_storage(MemoryStorage::default()),
			memo_budget: DEFAULT_MEMO_BUDGET,
		}
	}
}

impl BuilderState {
	fn validate(&self) -> Result<(), BuildError> {
		let mut services = HashMap::new();
		let mut service_ids = HashMap::new();
		for service in &self.services {
			if services
				.insert(service.service_type(), service.service_name())
				.is_some()
			{
				return Err(BuildError::DuplicateService {
					service: service.service_name(),
				});
			}
			if let Some(first) = service_ids.insert(service.service_id(), service.service_name()) {
				return Err(BuildError::DuplicateServiceId {
					service_id: service.service_id(),
					first,
					duplicate: service.service_name(),
				});
			}
		}

		let mut resolvers = HashMap::new();
		for resolver in &self.resolvers {
			if let Some(first) = resolvers.insert(resolver.query_id, resolver.resolver_name) {
				return Err(BuildError::DuplicateResolver {
					query: resolver.query_id,
					first,
					duplicate: resolver.resolver_name,
				});
			}
		}
		Ok(())
	}
}

struct ResolverDefinition {
	query_id: QueryId,
	resolver_name: &'static str,
	implementation: ResolverImplementation,
	resolver: Arc<dyn ErasedResolver>,
}

trait ErasedServiceFactory {
	fn service_type(&self) -> TypeId;
	fn service_id(&self) -> ServiceId;
	fn service_name(&self) -> &'static str;
	fn create(self: Box<Self>, compiler: WeakCompiler) -> Result<CreatedService, BoxError>;
}

struct ServiceFactory<S: Service> {
	config: S::Config,
}

impl<S: Service> ErasedServiceFactory for ServiceFactory<S> {
	fn service_type(&self) -> TypeId {
		TypeId::of::<S>()
	}

	fn service_id(&self) -> ServiceId {
		S::SERVICE_ID
	}

	fn service_name(&self) -> &'static str {
		type_name::<S>()
	}

	fn create(self: Box<Self>, compiler: WeakCompiler) -> Result<CreatedService, BoxError> {
		let (runtime, state) =
			S::create(self.config, compiler).map_err(|error| Box::new(error) as BoxError)?;
		Ok(CreatedService {
			service_type: TypeId::of::<S>(),
			runtime: Arc::new(runtime),
			state_codec: ErasedServiceStateCodec::new::<S>(),
			state: ErasedServiceState::new::<S>(state),
		})
	}
}

struct CreatedService {
	service_type: TypeId,
	runtime: Arc<ErasedValue>,
	state_codec: ErasedServiceStateCodec,
	state: ErasedServiceState,
}

#[cfg(test)]
mod tests {
	use std::convert::Infallible;
	use std::fmt;
	use std::future::Future;
	use std::pin::pin;
	use std::rc::Rc;
	use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
	use std::sync::Arc;
	use std::task::{Context, Poll, Waker};

	use super::{
		BuildError, Compiler, HistoryCompatibilityError, HistoryError, ResolverImplementation,
	};
	use crate::memo_cache::DEFAULT_MEMO_BUDGET;
	use crate::{
		Artifact, ArtifactOutput, ContentId, EncodedRecord, Entity, EntityId, ImplementationId, Input,
		InputValue, InvocationId, Many, MemoryStorage, MemoryStorageError, Output, OutputMaterializer,
		OutputValue, PersistableValue, PublishOutcome, Query, RecordKey, ResolveError, RevisionId,
		SchemaId, Service, ServiceId, Set, ShapeId, Storage, StorageCorruption, StoreOutcome,
		Transient, ValueId, ValueIdentity, WeakCompiler,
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

	#[derive(Clone)]
	struct Source(String);

	impl ValueIdentity for Source {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Source {
		type Persistence = Transient;

		const SCHEMA_ID: SchemaId = SchemaId::new([1; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl InputValue for Source {
		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;
	}

	impl OutputValue for Source {
		type Persistence = ArtifactOutput;

		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;

		fn materialize(
			self,
			materializer: &mut OutputMaterializer<'_>,
		) -> Result<Self::Resolved, ResolveError> {
			materializer.artifact(self)
		}
	}

	#[derive(Clone)]
	struct Ast(String);

	impl ValueIdentity for Ast {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Ast {
		type Persistence = Transient;

		const SCHEMA_ID: SchemaId = SchemaId::new([2; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl InputValue for Ast {
		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;
	}

	impl OutputValue for Ast {
		type Persistence = ArtifactOutput;

		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;

		fn materialize(
			self,
			materializer: &mut OutputMaterializer<'_>,
		) -> Result<Self::Resolved, ResolveError> {
			materializer.artifact(self)
		}
	}

	async fn parse(_: Input<Source>) -> Result<Output<Ast>, Infallible> {
		Ok(Output::new(Ast(String::new())))
	}

	async fn parse_scalar(_: Input<u32>) -> Result<Output<Ast>, Infallible> {
		Ok(Output::new(Ast(String::new())))
	}

	type AggregateInput = (Option<Source>, Many<Ast>, Set<u32>);
	type AggregateOutput = (Many<Ast>, Set<u32>);

	async fn aggregate(_: Input<AggregateInput>) -> Result<Output<AggregateOutput>, Infallible> {
		Ok(Output::new((Many::new(Vec::new()), Set::new(Vec::new()))))
	}

	#[derive(Default)]
	struct Config {
		value: usize,
	}

	struct TestService {
		value: usize,
		compiler: WeakCompiler,
	}

	impl Service for TestService {
		const SERVICE_ID: ServiceId = ServiceId::new([41; 32]);

		type Config = Config;
		type State = String;
		type Error = Infallible;

		fn create(
			config: Self::Config,
			compiler: WeakCompiler,
		) -> Result<(Self, Self::State), Self::Error> {
			assert!(compiler.upgrade().is_none());
			Ok((
				Self {
					value: config.value,
					compiler,
				},
				String::from("initial"),
			))
		}
	}

	struct StatefulService;

	impl Service for StatefulService {
		const SERVICE_ID: ServiceId = ServiceId::new([45; 32]);

		type Config = String;
		type State = String;
		type Error = Infallible;

		fn create(state: Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, state))
		}
	}

	struct IncompatibleStatefulService;

	impl Service for IncompatibleStatefulService {
		const SERVICE_ID: ServiceId = StatefulService::SERVICE_ID;

		type Config = ();
		type State = u64;
		type Error = Infallible;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, 0))
		}
	}

	struct LocalConfig(Rc<()>);

	impl Default for LocalConfig {
		fn default() -> Self {
			Self(Rc::new(()))
		}
	}

	struct LocalConfigService;

	impl Service for LocalConfigService {
		const SERVICE_ID: ServiceId = ServiceId::new([46; 32]);

		type Config = LocalConfig;
		type State = ();
		type Error = Infallible;

		fn create(config: Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			let LocalConfig(value) = config;
			drop(value);
			Ok((Self, ()))
		}
	}

	struct TestStorage {
		inner: MemoryStorage,
		missing_records: bool,
		conflicting_writes: bool,
		stale_empty_read: AtomicBool,
	}

	impl TestStorage {
		fn missing_records(inner: MemoryStorage) -> Self {
			Self {
				inner,
				missing_records: true,
				conflicting_writes: false,
				stale_empty_read: AtomicBool::new(false),
			}
		}

		fn conflicting_writes() -> Self {
			Self {
				inner: MemoryStorage::new(),
				missing_records: false,
				conflicting_writes: true,
				stale_empty_read: AtomicBool::new(false),
			}
		}

		fn stale_empty(inner: MemoryStorage) -> Self {
			Self {
				inner,
				missing_records: false,
				conflicting_writes: false,
				stale_empty_read: AtomicBool::new(true),
			}
		}
	}

	impl Storage for TestStorage {
		type Error = MemoryStorageError;

		async fn load_record(&self, key: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
			if self.missing_records {
				Ok(None)
			} else {
				self.inner.load_record(key).await
			}
		}

		async fn store_record(&self, record: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
			if self.conflicting_writes {
				Ok(StoreOutcome::Conflict)
			} else {
				self.inner.store_record(record).await
			}
		}

		async fn load_memo_candidate(
			&self,
			invocation: InvocationId,
			implementation: ImplementationId,
		) -> Result<Option<Arc<[u8]>>, Self::Error> {
			self
				.inner
				.load_memo_candidate(invocation, implementation)
				.await
		}

		async fn store_memo_candidate(
			&self,
			invocation: InvocationId,
			implementation: ImplementationId,
			memo: Arc<[u8]>,
		) -> Result<(), Self::Error> {
			self
				.inner
				.store_memo_candidate(invocation, implementation, memo)
				.await
		}

		async fn current_revision(&self) -> Result<Option<RevisionId>, Self::Error> {
			if self.stale_empty_read.swap(false, Ordering::SeqCst) {
				Ok(None)
			} else {
				self.inner.current_revision().await
			}
		}

		async fn compare_exchange_revision(
			&self,
			expected: Option<RevisionId>,
			next: RevisionId,
		) -> Result<PublishOutcome, Self::Error> {
			self.inner.compare_exchange_revision(expected, next).await
		}
	}

	#[test]
	fn builds_typed_immutable_registries() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(Some(Config { value: 7 }));
		builder.resolver(parse).version(3);

		let compiler = block_on(builder.build()).expect("compiler should build");
		let service = compiler
			.service::<TestService>()
			.expect("service should exist");
		assert_eq!(service.value, 7);
		assert!(service.compiler.upgrade().is_some());
		assert_eq!(
			compiler
				.service_state::<TestService>()
				.expect("state should exist")
				.as_str(),
			"initial",
		);
		assert!(compiler.has_resolver::<Query<Source, Ast>>());
		assert_eq!(
			compiler.resolver_implementation::<Query<Source, Ast>>(),
			Some(ResolverImplementation::Version(3)),
		);
		assert_eq!(compiler.service_count(), 1);
		assert_eq!(compiler.resolver_count(), 1);
		let revision = compiler.current_revision();
		assert_eq!(revision.id(), RevisionId::of_manifest(revision.manifest()));
	}

	#[test]
	fn builder_configures_one_compiler_wide_memo_budget() {
		let default = block_on(Compiler::builder().build()).expect("default compiler should build");
		assert_eq!(default.inner.memo_cache.budget(), DEFAULT_MEMO_BUDGET);

		let mut builder = Compiler::builder();
		builder.memo_budget(17);
		let configured = block_on(builder.build()).expect("configured compiler should build");
		assert_eq!(configured.inner.memo_cache.budget(), 17);
	}

	#[test]
	fn absent_service_lookup_is_none() {
		let compiler = block_on(Compiler::builder().build()).expect("empty compiler should build");
		assert!(compiler.service::<TestService>().is_none());
	}

	#[test]
	fn registered_service_state_codecs_hydrate_through_type_erasure() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(None);
		let compiler = block_on(builder.build()).expect("compiler should build");
		let codec = compiler
			.service_state_codec::<TestService>()
			.expect("registered service should retain its state codec");

		assert_eq!(codec.service_id(), TestService::SERVICE_ID);
		assert_eq!(codec.codec_id(), <String as PersistableValue>::CODEC_ID);

		let restored = String::from("restored");
		let hydrated = codec
			.decode(restored.value_id(), &restored.encode())
			.expect("canonical state should hydrate");
		assert_eq!(
			hydrated
				.typed::<TestService>()
				.expect("hydrated state should retain its concrete type")
				.as_str(),
			"restored",
		);

		let error = match codec.decode(restored.value_id(), &[0xff]) {
			Ok(_) => panic!("invalid UTF-8 should fail"),
			Err(error) => error,
		};
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::Decode { .. }),
		));
		assert!(error.is::<std::string::FromUtf8Error>());
	}

	#[test]
	fn existing_history_hydrates_state_instead_of_constructor_candidate() {
		let storage = MemoryStorage::new();
		let mut first = Compiler::builder();
		first
			.storage(storage.clone())
			.service::<StatefulService>(Some(String::from("stored")));
		let first = block_on(first.build()).expect("initial compiler should build");
		let revision = first.revision_id();

		let mut reopened = Compiler::builder();
		reopened
			.storage(storage)
			.service::<StatefulService>(Some(String::from("discarded")));
		let reopened = block_on(reopened.build()).expect("stored compiler should reopen");

		assert_eq!(reopened.revision_id(), revision);
		assert_eq!(
			reopened
				.service_state::<StatefulService>()
				.expect("stored state should hydrate")
				.as_str(),
			"stored",
		);
	}

	#[test]
	fn build_future_is_send_even_when_service_configuration_is_not() {
		fn assert_send<T: Send>(_: &T) {}

		let mut builder = Compiler::builder();
		builder.service::<LocalConfigService>(Some(LocalConfig(Rc::new(()))));
		let build = builder.build();
		assert_send(&build);
		block_on(build).expect("local configuration should be consumed before storage I/O");
	}

	#[test]
	fn stored_and_registered_service_sets_must_match() {
		let stored_service = MemoryStorage::new();
		let mut first = Compiler::builder();
		first
			.storage(stored_service.clone())
			.service::<StatefulService>(Some(String::from("stored")));
		block_on(first.build()).expect("initial compiler should build");

		let mut missing_registration = Compiler::builder();
		missing_registration.storage(stored_service.clone());
		assert!(matches!(
			block_on(missing_registration.build()),
			Err(BuildError::History {
				source: HistoryError::Compatibility(
					HistoryCompatibilityError::StoredServiceNotRegistered {
						service_id: StatefulService::SERVICE_ID,
					},
				),
			}),
		));

		let empty_history = MemoryStorage::new();
		let mut empty = Compiler::builder();
		empty.storage(empty_history.clone());
		block_on(empty.build()).expect("empty history should build");

		let mut missing_stored_service = Compiler::builder();
		missing_stored_service
			.storage(empty_history)
			.service::<StatefulService>(Some(String::from("new")));
		assert!(matches!(
			block_on(missing_stored_service.build()),
			Err(BuildError::History {
				source: HistoryError::Compatibility(
					HistoryCompatibilityError::RegisteredServiceNotStored {
						service_id: StatefulService::SERVICE_ID,
						..
					},
				),
			}),
		));

		let mut rebuilt = Compiler::builder();
		rebuilt
			.storage(stored_service.new_history())
			.service::<IncompatibleStatefulService>(None);
		block_on(rebuilt.build()).expect("a fresh history should permit a clean rebuild");
	}

	#[test]
	fn stored_state_codec_must_match_registration() {
		let storage = MemoryStorage::new();
		let mut first = Compiler::builder();
		first
			.storage(storage.clone())
			.service::<StatefulService>(Some(String::from("stored")));
		block_on(first.build()).expect("initial compiler should build");

		let mut incompatible = Compiler::builder();
		incompatible
			.storage(storage)
			.service::<IncompatibleStatefulService>(None);
		assert!(matches!(
			block_on(incompatible.build()),
			Err(BuildError::History {
				source: HistoryError::Compatibility(
					HistoryCompatibilityError::ServiceStateCodecMismatch {
						service_id: StatefulService::SERVICE_ID,
						stored,
						registered,
					},
				),
			}) if stored == <String as PersistableValue>::CODEC_ID
				&& registered == <u64 as PersistableValue>::CODEC_ID,
		));
	}

	#[test]
	fn missing_required_record_is_storage_corruption() {
		let storage = MemoryStorage::new();
		let mut first = Compiler::builder();
		first.storage(storage.clone());
		let first = block_on(first.build()).expect("initial compiler should build");

		let mut reopened = Compiler::builder();
		reopened.storage(TestStorage::missing_records(storage));
		let error = match block_on(reopened.build()) {
			Ok(_) => panic!("missing manifest should fail"),
			Err(error) => error,
		};
		let BuildError::History {
			source: HistoryError::Storage(source),
		} = error
		else {
			panic!("unexpected build error");
		};
		assert!(matches!(
			source.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::MissingRecord {
				key: RecordKey::Revision(revision),
			}) if *revision == first.revision_id(),
		));
	}

	#[test]
	fn immutable_record_conflict_is_storage_corruption() {
		let mut builder = Compiler::builder();
		builder.storage(TestStorage::conflicting_writes());
		let error = match block_on(builder.build()) {
			Ok(_) => panic!("conflicting manifest should fail"),
			Err(error) => error,
		};
		let BuildError::History {
			source: HistoryError::Storage(source),
		} = error
		else {
			panic!("unexpected build error");
		};
		assert!(matches!(
			source.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::ConflictingRecord {
				key: RecordKey::DependencyGenerations { .. },
			}),
		));
	}

	#[test]
	fn initial_publication_race_adopts_the_winning_revision() {
		let storage = MemoryStorage::new();
		let mut winner = Compiler::builder();
		winner
			.storage(storage.clone())
			.service::<StatefulService>(Some(String::from("winner")));
		let winner = block_on(winner.build()).expect("winning compiler should build");

		let mut loser = Compiler::builder();
		loser
			.storage(TestStorage::stale_empty(storage))
			.service::<StatefulService>(Some(String::from("loser")));
		let loser = block_on(loser.build()).expect("loser should adopt the winner");

		assert_eq!(loser.revision_id(), winner.revision_id());
		assert_eq!(
			loser
				.service_state::<StatefulService>()
				.expect("winner state should hydrate")
				.as_str(),
			"winner",
		);
	}

	#[test]
	fn service_uses_default_configuration() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(None);

		let compiler = block_on(builder.build()).expect("compiler should build");
		assert_eq!(
			compiler
				.service::<TestService>()
				.expect("service should exist")
				.value,
			0,
		);
	}

	#[test]
	fn infers_composite_query_shape_from_async_function() {
		let mut builder = Compiler::builder();
		builder.resolver(aggregate);

		let compiler = block_on(builder.build()).expect("compiler should build");
		assert!(compiler.has_resolver::<Query<AggregateInput, AggregateOutput>>());
	}

	#[test]
	fn duplicate_service_is_rejected_before_construction() {
		static CONSTRUCTIONS: AtomicUsize = AtomicUsize::new(0);

		struct CountedService;

		impl Service for CountedService {
			const SERVICE_ID: ServiceId = ServiceId::new([42; 32]);

			type Config = ();
			type State = ();
			type Error = Infallible;

			fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
				CONSTRUCTIONS.fetch_add(1, Ordering::SeqCst);
				Ok((Self, ()))
			}
		}

		let mut builder = Compiler::builder();
		builder
			.service::<CountedService>(None)
			.service::<CountedService>(None);
		assert!(matches!(
			block_on(builder.build()),
			Err(BuildError::DuplicateService { .. })
		));
		assert_eq!(CONSTRUCTIONS.load(Ordering::SeqCst), 0);
	}

	#[test]
	fn duplicate_durable_service_identity_is_rejected() {
		struct FirstService;
		struct SecondService;

		impl Service for FirstService {
			const SERVICE_ID: ServiceId = ServiceId::new([44; 32]);

			type Config = ();
			type State = ();
			type Error = Infallible;

			fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
				Ok((Self, ()))
			}
		}

		impl Service for SecondService {
			const SERVICE_ID: ServiceId = ServiceId::new([44; 32]);

			type Config = ();
			type State = ();
			type Error = Infallible;

			fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
				Ok((Self, ()))
			}
		}

		let mut builder = Compiler::builder();
		builder
			.service::<FirstService>(None)
			.service::<SecondService>(None);
		assert!(matches!(
			block_on(builder.build()),
			Err(BuildError::DuplicateServiceId {
				service_id: FirstService::SERVICE_ID,
				..
			}),
		));
	}

	#[test]
	fn duplicate_query_shape_is_rejected() {
		let mut builder = Compiler::builder();
		builder.resolver(parse);
		builder.resolver(parse);
		assert!(matches!(
			block_on(builder.build()),
			Err(BuildError::DuplicateResolver { .. })
		));
	}

	#[test]
	fn resolvers_may_share_an_output_shape() {
		let mut builder = Compiler::builder();
		builder.resolver(parse);
		builder.resolver(parse_scalar);

		let compiler = block_on(builder.build()).expect("compiler should build");
		assert!(compiler.has_resolver::<Query<Source, Ast>>());
		assert!(compiler.has_resolver::<Query<u32, Ast>>());
		assert_eq!(compiler.resolver_count(), 2);
	}

	#[derive(Debug)]
	struct ConstructionError;

	impl fmt::Display for ConstructionError {
		fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
			formatter.write_str("construction failed")
		}
	}

	impl std::error::Error for ConstructionError {}

	struct FailingService;

	impl Service for FailingService {
		const SERVICE_ID: ServiceId = ServiceId::new([43; 32]);

		type Config = ();
		type State = ();
		type Error = ConstructionError;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Err(ConstructionError)
		}
	}

	#[test]
	fn concrete_service_error_is_preserved() {
		let mut builder = Compiler::builder();
		builder.service::<FailingService>(None);
		let error = match block_on(builder.build()) {
			Ok(_) => panic!("service should fail"),
			Err(error) => error,
		};
		let BuildError::Service { source, .. } = error else {
			panic!("unexpected build error");
		};
		assert!(source.downcast_ref::<ConstructionError>().is_some());
	}

	#[test]
	fn builder_is_single_use() {
		let mut builder = Compiler::builder();
		let _compiler = block_on(builder.build()).expect("first build should work");
		assert!(matches!(
			block_on(builder.build()),
			Err(BuildError::AlreadyBuilt)
		));
	}

	#[test]
	fn entity_and_artifact_values_have_distinct_identity_families() {
		let source = Source(String::from("same"));
		let entity = Entity::<Source>::new(EntityId::new([9; 32]));
		assert_eq!(entity, entity);
		assert_ne!(source.value_id(), entity.value_id());
	}
}
