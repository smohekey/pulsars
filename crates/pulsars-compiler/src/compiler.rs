use std::any::{type_name, TypeId};
use std::collections::HashMap;
use std::error::Error;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use thiserror::Error;

use crate::{
	execution::{ContentStore, ErasedResolver, ErasedValue, TypedResolver},
	revision::{ErasedServiceState, ErasedServiceStateCodec, Revision},
	ImplementationId, InputValue, OutputValue, Query, QueryId, QueryShape, Resolver, RevisionId,
	Service, ServiceId,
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

/// Error returned while freezing a [`CompilerBuilder`].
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

	/// Builds a fully configured compiler and freezes its registries.
	pub fn build(&mut self) -> Result<Compiler, BuildError> {
		let state = self.state.take().ok_or(BuildError::AlreadyBuilt)?;
		state.validate()?;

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
			writer: Mutex::new(()),
			resolvers,
			contents: ContentStore::default(),
		});
		let weak = WeakCompiler {
			inner: Arc::downgrade(&inner),
		};

		let mut services = HashMap::new();
		let mut service_state_codecs = HashMap::new();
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
		assert!(
			inner
				.current
				.set(RwLock::new(Revision::initial(service_states)))
				.is_ok(),
			"initial compiler revision is initialized exactly once",
		);
		inner.ready.store(true, Ordering::Release);

		Ok(Compiler { inner })
	}

	fn state_mut(&mut self) -> &mut BuilderState {
		self
			.state
			.as_mut()
			.expect("compiler builder has already been consumed")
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

	/// Returns the storage-neutral identity of the current semantic revision.
	#[must_use]
	pub fn revision_id(&self) -> RevisionId {
		self.current_revision().id()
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
	pub(crate) service_state_codecs: OnceLock<HashMap<ServiceId, ErasedServiceStateCodec>>,
	pub(crate) current: OnceLock<RwLock<Arc<Revision>>>,
	pub(crate) writer: Mutex<()>,
	pub(crate) resolvers: HashMap<QueryId, ResolverEntry>,
	pub(crate) contents: ContentStore,
}

pub(crate) struct ResolverEntry {
	pub(crate) implementation: ResolverImplementation,
	pub(crate) resolver: Arc<dyn ErasedResolver>,
}

#[derive(Default)]
struct BuilderState {
	services: Vec<Box<dyn ErasedServiceFactory>>,
	resolvers: Vec<ResolverDefinition>,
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
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::{BuildError, Compiler, ResolverImplementation};
	use crate::{
		Artifact, ArtifactOutput, ContentId, Entity, EntityId, Input, InputValue, Many, Output,
		OutputMaterializer, OutputValue, PersistableValue, Query, ResolveError, RevisionId, SchemaId,
		Service, ServiceId, Set, ShapeId, StorageCorruption, Transient, ValueId, ValueIdentity,
		WeakCompiler,
	};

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

	#[test]
	fn builds_typed_immutable_registries() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(Some(Config { value: 7 }));
		builder.resolver(parse).version(3);

		let compiler = builder.build().expect("compiler should build");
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
	fn absent_service_lookup_is_none() {
		let compiler = Compiler::builder()
			.build()
			.expect("empty compiler should build");
		assert!(compiler.service::<TestService>().is_none());
	}

	#[test]
	fn registered_service_state_codecs_hydrate_through_type_erasure() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(None);
		let compiler = builder.build().expect("compiler should build");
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
	fn service_uses_default_configuration() {
		let mut builder = Compiler::builder();
		builder.service::<TestService>(None);

		let compiler = builder.build().expect("compiler should build");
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

		let compiler = builder.build().expect("compiler should build");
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
			builder.build(),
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
			builder.build(),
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
			builder.build(),
			Err(BuildError::DuplicateResolver { .. })
		));
	}

	#[test]
	fn resolvers_may_share_an_output_shape() {
		let mut builder = Compiler::builder();
		builder.resolver(parse);
		builder.resolver(parse_scalar);

		let compiler = builder.build().expect("compiler should build");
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
		let error = match builder.build() {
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
		let _compiler = builder.build().expect("first build should work");
		assert!(matches!(builder.build(), Err(BuildError::AlreadyBuilt)));
	}

	#[test]
	fn entity_and_artifact_values_have_distinct_identity_families() {
		let source = Source(String::from("same"));
		let entity = Entity::<Source>::new(EntityId::new([9; 32]));
		assert_eq!(entity, entity);
		assert_ne!(source.value_id(), entity.value_id());
	}
}
