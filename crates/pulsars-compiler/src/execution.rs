use std::any::{type_name, Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::future::{poll_fn, Future};
use std::marker::PhantomData;
use std::ops::AsyncFnOnce;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::task::{Context, Poll};

use thiserror::Error;

use crate::{
	Artifact, Compiler, ContentId, Entity, EntityId, Input, InputValue, InvocationId, OutputValue,
	QueryId, QueryShape, Resolver, SchemaId, ValueId, ValueIdentity,
};

pub(crate) type ErasedValue = dyn Any + Send + Sync + 'static;
type BoxValue = Box<ErasedValue>;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

thread_local! {
	static AMBIENT: RefCell<Vec<AmbientFrame>> = const { RefCell::new(Vec::new()) };
}

/// Cloneable error returned by query invocation and contextual artifact loading.
#[derive(Clone)]
pub struct ResolveError(Arc<anyhow::Error>);

impl ResolveError {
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

	/// Iterates from the contextual error to its root cause.
	pub fn chain(&self) -> anyhow::Chain<'_> {
		self.0.chain()
	}

	fn engine(error: EngineError) -> Self {
		Self(Arc::new(anyhow::Error::new(error)))
	}

	fn resolver<E>(query: QueryId, error: E) -> Self
	where
		E: Error + Send + Sync + 'static,
	{
		Self(Arc::new(
			anyhow::Error::new(error).context(format!("resolver for query {query} failed")),
		))
	}
}

impl fmt::Debug for ResolveError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.0, formatter)
	}
}

impl fmt::Display for ResolveError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(&self.0, formatter)
	}
}

impl Error for ResolveError {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		Some(self.0.as_ref().as_ref())
	}
}

/// Concrete framework failure carried through [`ResolveError`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum EngineError {
	/// An ambient operation was created outside [`Compiler::read`].
	#[error("ambient compiler operation requires an active compiler read scope")]
	OutsideReadScope,

	/// An ambient operation outlived the structured read which created it.
	#[error("the compiler read scope has already closed")]
	ClosedReadScope,

	/// No resolver exists for the requested exact query shape.
	#[error("no resolver is registered for query {0}")]
	MissingResolver(QueryId),

	/// A nested invocation repeated one of its ancestor invocation identities.
	#[error("query invocation {0} recursively depends on itself")]
	ResolutionCycle(InvocationId),

	/// An internal erased value did not match its registered query shape.
	#[error("registered query {query} received an incompatible {position} value")]
	QueryTypeMismatch {
		/// Durable identity of the affected query shape.
		query: QueryId,
		/// Whether the incompatible erased value was an input or output.
		position: &'static str,
	},

	/// No authoritative binding exists for a requested entity.
	#[error("artifact entity {entity} with schema {schema} has not been materialized")]
	UnknownEntity {
		/// Artifact schema expected by the typed entity handle.
		schema: SchemaId,
		/// Stable logical entity identity.
		entity: EntityId,
	},

	/// An entity binding referenced absent authoritative content.
	#[error("content {content} for artifact entity {entity} is unavailable")]
	MissingContent {
		/// Stable logical entity identity.
		entity: EntityId,
		/// Missing immutable content identity.
		content: ContentId,
	},

	/// Two Rust artifact types declared the same stable schema identity.
	#[error(
		"schema {schema} was materialized as both `{existing}` and `{incoming}` in one compiler"
	)]
	SchemaTypeConflict {
		/// Conflicting stable artifact schema.
		schema: SchemaId,
		/// First process-local Rust type registered for the schema.
		existing: &'static str,
		/// Conflicting process-local Rust type.
		incoming: &'static str,
	},

	/// A panic poisoned the authoritative in-memory artifact store.
	#[error("the in-memory artifact store was poisoned")]
	ArtifactStorePoisoned,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct EntityKey {
	schema: SchemaId,
	entity: EntityId,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct ContentKey {
	schema: SchemaId,
	content: ContentId,
}

struct StoredContent {
	value: Arc<ErasedValue>,
	type_id: TypeId,
	type_name: &'static str,
}

#[derive(Default)]
struct ArtifactStore {
	schema_types: HashMap<SchemaId, (TypeId, &'static str)>,
	entities: HashMap<EntityKey, ContentId>,
	contents: HashMap<ContentKey, StoredContent>,
}

pub(crate) struct StagedArtifact {
	schema: SchemaId,
	entity: EntityId,
	content: ContentId,
	value: Arc<ErasedValue>,
	type_id: TypeId,
	type_name: &'static str,
}

/// Authoritative in-memory content and entity bindings for the current static shell.
#[derive(Default)]
pub(crate) struct ExecutionState {
	artifacts: RwLock<ArtifactStore>,
}

impl ExecutionState {
	fn commit(&self, staged: Vec<StagedArtifact>) -> Result<(), ResolveError> {
		let mut store = self
			.artifacts
			.write()
			.map_err(|_| ResolveError::engine(EngineError::ArtifactStorePoisoned))?;

		let mut staged_types = HashMap::new();
		for artifact in &staged {
			if let Some((existing_type, existing_name)) = store.schema_types.get(&artifact.schema)
				&& *existing_type != artifact.type_id
			{
				return Err(schema_type_conflict(
					artifact.schema,
					existing_name,
					artifact.type_name,
				));
			}
			if let Some((existing_type, existing_name)) =
				staged_types.insert(artifact.schema, (artifact.type_id, artifact.type_name))
				&& existing_type != artifact.type_id
			{
				return Err(schema_type_conflict(
					artifact.schema,
					existing_name,
					artifact.type_name,
				));
			}

			let content_key = ContentKey {
				schema: artifact.schema,
				content: artifact.content,
			};
			if let Some(existing) = store.contents.get(&content_key)
				&& existing.type_id != artifact.type_id
			{
				return Err(schema_type_conflict(
					artifact.schema,
					existing.type_name,
					artifact.type_name,
				));
			}
		}

		for artifact in staged {
			let content_key = ContentKey {
				schema: artifact.schema,
				content: artifact.content,
			};
			store
				.schema_types
				.entry(artifact.schema)
				.or_insert((artifact.type_id, artifact.type_name));
			store.contents.entry(content_key).or_insert(StoredContent {
				value: artifact.value,
				type_id: artifact.type_id,
				type_name: artifact.type_name,
			});
			store.entities.insert(
				EntityKey {
					schema: artifact.schema,
					entity: artifact.entity,
				},
				artifact.content,
			);
		}
		Ok(())
	}

	fn load<T: Artifact>(&self, entity: Entity<T>) -> Result<T, ResolveError> {
		let store = self
			.artifacts
			.read()
			.map_err(|_| ResolveError::engine(EngineError::ArtifactStorePoisoned))?;
		let entity_id = entity.id();
		let content = store
			.entities
			.get(&EntityKey {
				schema: T::SCHEMA_ID,
				entity: entity_id,
			})
			.copied()
			.ok_or_else(|| {
				ResolveError::engine(EngineError::UnknownEntity {
					schema: T::SCHEMA_ID,
					entity: entity_id,
				})
			})?;
		let stored = store
			.contents
			.get(&ContentKey {
				schema: T::SCHEMA_ID,
				content,
			})
			.ok_or_else(|| {
				ResolveError::engine(EngineError::MissingContent {
					entity: entity_id,
					content,
				})
			})?;
		let value = stored
			.value
			.clone()
			.downcast::<T>()
			.map_err(|_| schema_type_conflict(T::SCHEMA_ID, stored.type_name, type_name::<T>()))?;
		Ok(value.as_ref().clone())
	}
}

fn schema_type_conflict(
	schema: SchemaId,
	existing: &'static str,
	incoming: &'static str,
) -> ResolveError {
	ResolveError::engine(EngineError::SchemaTypeConflict {
		schema,
		existing,
		incoming,
	})
}

/// Internal recursive output materializer used by [`OutputValue`] implementations.
#[doc(hidden)]
pub struct OutputMaterializer<'a> {
	execution: &'a ExecutionState,
	invocation: InvocationId,
	path: Vec<u8>,
	staged: &'a mut Vec<StagedArtifact>,
}

impl<'a> OutputMaterializer<'a> {
	fn root(
		execution: &'a ExecutionState,
		invocation: InvocationId,
		staged: &'a mut Vec<StagedArtifact>,
	) -> Self {
		Self {
			execution,
			invocation,
			path: Vec::new(),
			staged,
		}
	}

	/// Materializes one artifact leaf at the current structural output path.
	pub fn artifact<T: Artifact>(&mut self, value: T) -> Result<Entity<T>, ResolveError> {
		let entity = EntityId::output(self.invocation, &self.path);
		let content = value.content_id();
		self.staged.push(StagedArtifact {
			schema: T::SCHEMA_ID,
			entity,
			content,
			value: Arc::new(value),
			type_id: TypeId::of::<T>(),
			type_name: type_name::<T>(),
		});
		Ok(Entity::new(entity))
	}

	pub(crate) fn field(&mut self, index: usize) -> OutputMaterializer<'_> {
		self.child(0x01, &(index as u64).to_le_bytes())
	}

	pub(crate) fn optional(&mut self) -> OutputMaterializer<'_> {
		self.child(0x02, &[])
	}

	pub(crate) fn position(&mut self, index: usize) -> OutputMaterializer<'_> {
		self.child(0x03, &(index as u64).to_le_bytes())
	}

	pub(crate) fn member(&mut self, identity: ValueId) -> OutputMaterializer<'_> {
		self.child(0x04, identity.as_bytes())
	}

	fn child(&mut self, tag: u8, bytes: &[u8]) -> OutputMaterializer<'_> {
		let mut path = self.path.clone();
		path.push(tag);
		path.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
		path.extend_from_slice(bytes);
		OutputMaterializer {
			execution: self.execution,
			invocation: self.invocation,
			path,
			staged: self.staged,
		}
	}
}

pub(crate) trait ErasedResolver: Send + Sync + 'static {
	fn resolve(
		self: Arc<Self>,
		compiler: Compiler,
		frame: AmbientFrame,
		invocation: InvocationId,
		input: BoxValue,
	) -> BoxFuture<Result<BoxValue, ResolveError>>;
}

pub(crate) struct TypedResolver<R, Q> {
	resolver: R,
	marker: PhantomData<fn() -> Q>,
}

impl<R, Q> TypedResolver<R, Q> {
	pub(crate) fn new(resolver: R) -> Self {
		Self {
			resolver,
			marker: PhantomData,
		}
	}
}

impl<R, Q> ErasedResolver for TypedResolver<R, Q>
where
	Q: QueryShape,
	R: Resolver<Q>,
{
	fn resolve(
		self: Arc<Self>,
		compiler: Compiler,
		frame: AmbientFrame,
		invocation: InvocationId,
		input: BoxValue,
	) -> BoxFuture<Result<BoxValue, ResolveError>> {
		let input = match input.downcast::<<Q::Input as InputValue>::Resolved>() {
			Ok(input) => *input,
			Err(_) => {
				return Box::pin(async {
					Err(ResolveError::engine(EngineError::QueryTypeMismatch {
						query: Q::QUERY_ID,
						position: "input",
					}))
				});
			}
		};
		let future = self.resolver.resolve(Input::new(input));

		Box::pin(async move {
			let output = ScopedResolverFuture::new(future, frame).await?;
			let output = output.map_err(|error| ResolveError::resolver(Q::QUERY_ID, error))?;
			let mut staged = Vec::new();
			let mut materializer =
				OutputMaterializer::root(&compiler.inner.execution, invocation, &mut staged);
			let resolved = output.into_inner().materialize(&mut materializer)?;
			compiler.inner.execution.commit(staged)?;
			Ok(Box::new(resolved) as BoxValue)
		})
	}
}

struct ReadScope {
	compiler: Compiler,
	open: AtomicBool,
}

impl ReadScope {
	fn close(&self) {
		self.open.store(false, Ordering::Release);
	}
}

struct ScopeLifetime(Arc<ReadScope>);

impl Drop for ScopeLifetime {
	fn drop(&mut self) {
		self.0.close();
	}
}

#[derive(Clone)]
pub(crate) struct AmbientFrame {
	scope: Weak<ReadScope>,
	invocation: Option<Arc<InvocationFrame>>,
}

impl AmbientFrame {
	fn root(scope: &Arc<ReadScope>) -> Self {
		Self {
			scope: Arc::downgrade(scope),
			invocation: None,
		}
	}

	fn capture() -> Result<Self, ResolveError> {
		AMBIENT
			.with(|ambient| ambient.borrow().last().cloned())
			.ok_or_else(|| ResolveError::engine(EngineError::OutsideReadScope))
	}

	fn scope(&self) -> Result<Arc<ReadScope>, ResolveError> {
		let scope = self
			.scope
			.upgrade()
			.ok_or_else(|| ResolveError::engine(EngineError::ClosedReadScope))?;
		if !scope.open.load(Ordering::Acquire) {
			return Err(ResolveError::engine(EngineError::ClosedReadScope));
		}
		Ok(scope)
	}

	fn child(&self, invocation: InvocationId) -> Result<Self, ResolveError> {
		let mut ancestor = self.invocation.as_deref();
		while let Some(frame) = ancestor {
			if frame.id == invocation {
				return Err(ResolveError::engine(EngineError::ResolutionCycle(
					invocation,
				)));
			}
			ancestor = frame.parent.as_deref();
		}
		Ok(Self {
			scope: self.scope.clone(),
			invocation: Some(Arc::new(InvocationFrame {
				id: invocation,
				parent: self.invocation.clone(),
			})),
		})
	}

	fn install(&self) -> AmbientGuard {
		AMBIENT.with(|ambient| ambient.borrow_mut().push(self.clone()));
		AmbientGuard
	}
}

struct InvocationFrame {
	id: InvocationId,
	parent: Option<Arc<InvocationFrame>>,
}

struct AmbientGuard;

impl Drop for AmbientGuard {
	fn drop(&mut self) {
		AMBIENT.with(|ambient| {
			ambient
				.borrow_mut()
				.pop()
				.expect("an installed ambient frame must remain on the stack");
		});
	}
}

struct ScopedResolverFuture<F> {
	future: Pin<Box<F>>,
	frame: AmbientFrame,
}

impl<F> ScopedResolverFuture<F> {
	fn new(future: F, frame: AmbientFrame) -> Self {
		Self {
			future: Box::pin(future),
			frame,
		}
	}
}

impl<F: Future> Future for ScopedResolverFuture<F> {
	type Output = Result<F::Output, ResolveError>;

	fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
		let _scope = match self.frame.scope() {
			Ok(scope) => scope,
			Err(error) => return Poll::Ready(Err(error)),
		};
		let _ambient = self.frame.install();
		self.future.as_mut().poll(context).map(Result::Ok)
	}
}

impl Compiler {
	/// Runs an asynchronous callback inside one structured ambient read scope.
	pub async fn read<F, R>(&self, callback: F) -> R
	where
		F: AsyncFnOnce() -> R,
	{
		let scope = Arc::new(ReadScope {
			compiler: self.clone(),
			open: AtomicBool::new(true),
		});
		let _lifetime = ScopeLifetime(scope.clone());
		let frame = AmbientFrame::root(&scope);
		let mut future = Box::pin(callback());
		poll_fn(|context| {
			let _ambient = frame.install();
			future.as_mut().poll(context)
		})
		.await
	}

	/// Invokes one root query inside an implicitly created read scope.
	pub async fn invoke<Q>(
		&self,
		input: <Q::Input as InputValue>::Resolved,
	) -> Result<<Q::Output as OutputValue>::Resolved, ResolveError>
	where
		Q: QueryShape,
	{
		self.read(async move || invoke::<Q>(input).await).await
	}
}

/// Invokes a typed query through the current ambient read scope.
pub fn invoke<Q>(
	input: <Q::Input as InputValue>::Resolved,
) -> impl Future<Output = Result<<Q::Output as OutputValue>::Resolved, ResolveError>> + Send
where
	Q: QueryShape,
{
	let frame = AmbientFrame::capture();
	async move {
		let frame = frame?;
		let scope = frame.scope()?;
		let compiler = scope.compiler.clone();
		drop(scope);

		let invocation = InvocationId::of(Q::QUERY_ID, input.value_id());
		let child = frame.child(invocation)?;
		let resolver = compiler
			.inner
			.resolvers
			.get(&Q::QUERY_ID)
			.ok_or_else(|| ResolveError::engine(EngineError::MissingResolver(Q::QUERY_ID)))?
			.resolver
			.clone();
		let output = resolver
			.resolve(compiler, child, invocation, Box::new(input))
			.await?;
		output
			.downcast::<<Q::Output as OutputValue>::Resolved>()
			.map(|output| *output)
			.map_err(|_| {
				ResolveError::engine(EngineError::QueryTypeMismatch {
					query: Q::QUERY_ID,
					position: "output",
				})
			})
	}
}

/// Loads an immutable artifact value through the current ambient read scope.
pub fn load<T: Artifact>(
	entity: Entity<T>,
) -> impl Future<Output = Result<T, ResolveError>> + Send {
	let frame = AmbientFrame::capture();
	async move {
		let frame = frame?;
		let scope = frame.scope()?;
		let compiler = scope.compiler.clone();
		drop(scope);
		compiler.inner.execution.load(entity)
	}
}

#[cfg(test)]
mod tests {
	use std::convert::Infallible;
	use std::fmt;
	use std::future::Future;
	use std::pin::{pin, Pin};
	use std::sync::Arc;
	use std::task::{Context, Poll, Waker};

	use super::{invoke, load, EngineError, OutputMaterializer, ResolveError};
	use crate::{
		Artifact, Compiler, ContentId, Entity, EntityId, Input, InputValue, Many, Output, OutputValue,
		Query, SchemaId, Set, ShapeId, ValueId, ValueIdentity,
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

	macro_rules! artifact {
		($type:ident, $schema:expr) => {
			impl ValueIdentity for $type {
				fn value_id(&self) -> ValueId {
					ValueId::artifact(Self::SCHEMA_ID, self.content_id())
				}
			}

			impl Artifact for $type {
				const SCHEMA_ID: SchemaId = SchemaId::new([$schema; 32]);

				fn content_id(&self) -> ContentId {
					ContentId::of_bytes(self.0.as_bytes())
				}
			}

			impl InputValue for $type {
				const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
				type Resolved = Entity<Self>;
			}

			impl OutputValue for $type {
				const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
				type Resolved = Entity<Self>;

				fn materialize(
					self,
					materializer: &mut OutputMaterializer<'_>,
				) -> Result<Self::Resolved, ResolveError> {
					materializer.artifact(self)
				}
			}
		};
	}

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Source(Arc<str>);
	artifact!(Source, 11);

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Ast(Arc<str>);
	artifact!(Ast, 12);

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Summary(Arc<str>);
	artifact!(Summary, 13);

	async fn source(input: Input<u32>) -> Result<Output<Source>, Infallible> {
		Ok(Output::new(Source(
			format!("module {}", input.into_inner()).into(),
		)))
	}

	async fn parse(input: Input<Source>) -> Result<Output<Ast>, ResolveError> {
		let source = load(input.into_inner()).await?;
		Ok(Output::new(Ast(format!("ast({})", source.0).into())))
	}

	async fn summarize(input: Input<u32>) -> Result<Output<Summary>, ResolveError> {
		let source = invoke::<Query<u32, Source>>(input.into_inner()).await?;
		let ast = invoke::<Query<Source, Ast>>(source).await?;
		let ast = load(ast).await?;
		Ok(Output::new(Summary(format!("summary({})", ast.0).into())))
	}

	fn pipeline_compiler() -> Compiler {
		let mut builder = Compiler::builder();
		builder.resolver(source);
		builder.resolver(parse);
		builder.resolver(summarize);
		builder.build().expect("compiler should build")
	}

	#[test]
	fn public_read_and_root_invocation_futures_are_send() {
		fn assert_send<T: Send>(_: T) {}

		let compiler = pipeline_compiler();
		assert_send(compiler.read(async || ()));
		assert_send(compiler.invoke::<Query<u32, Summary>>(7));
	}

	#[test]
	fn root_and_nested_invocation_materialize_loadable_artifacts() {
		let compiler = pipeline_compiler();
		let summary =
			block_on(compiler.invoke::<Query<u32, Summary>>(7)).expect("pipeline should resolve");
		let value = block_on(compiler.read(async || load(summary).await)).expect("summary should load");

		assert_eq!(value.0.as_ref(), "summary(ast(module 7))");
	}

	#[test]
	fn repeated_invocation_reuses_stable_output_entity_identity() {
		let compiler = pipeline_compiler();
		let (first, second, other) = block_on(compiler.read(async || {
			let first = invoke::<Query<u32, Source>>(1).await?;
			let second = invoke::<Query<u32, Source>>(1).await?;
			let other = invoke::<Query<u32, Source>>(2).await?;
			Ok::<_, ResolveError>((first, second, other))
		}))
		.expect("queries should resolve");

		assert_eq!(first, second);
		assert_ne!(first, other);
	}

	async fn constant(_: Input<u32>) -> Result<Output<Source>, Infallible> {
		Ok(Output::new(Source(Arc::from("shared"))))
	}

	#[test]
	fn equal_content_is_shared_across_distinct_entities() {
		let mut builder = Compiler::builder();
		builder.resolver(constant);
		let compiler = builder.build().expect("compiler should build");

		let (first, second) = block_on(compiler.read(async || {
			let first = invoke::<Query<u32, Source>>(1).await?;
			let second = invoke::<Query<u32, Source>>(2).await?;
			let first = load(first).await?;
			let second = load(second).await?;
			Ok::<_, ResolveError>((first, second))
		}))
		.expect("queries should resolve");

		assert!(Arc::ptr_eq(&first.0, &second.0));
	}

	type Structured = (Source, Option<Source>, Many<Source>, Set<Source>);

	async fn structured(_: Input<u32>) -> Result<Output<Structured>, Infallible> {
		let repeated = Source(Arc::from("repeated"));
		Ok(Output::new((
			Source(Arc::from("fixed")),
			Some(Source(Arc::from("optional"))),
			Many::new(vec![repeated.clone(), repeated]),
			Set::new(vec![
				Source(Arc::from("right")),
				Source(Arc::from("left")),
				Source(Arc::from("right")),
			]),
		)))
	}

	#[test]
	fn structural_output_paths_are_stable_and_distinguish_cardinality() {
		let mut builder = Compiler::builder();
		builder.resolver(structured);
		let compiler = builder.build().expect("compiler should build");

		let (first, repeated, other) = block_on(compiler.read(async || {
			let first = invoke::<Query<u32, Structured>>(1).await?;
			let repeated = invoke::<Query<u32, Structured>>(1).await?;
			let other = invoke::<Query<u32, Structured>>(2).await?;
			Ok::<_, ResolveError>((first, repeated, other))
		}))
		.expect("queries should resolve");

		assert_eq!(first, repeated);
		assert_ne!(first.0, other.0);
		assert_ne!(first.2[0], first.2[1]);
		assert_eq!(first.3.len(), 2);
	}

	#[test]
	fn invocation_outside_a_read_scope_is_rejected() {
		let error = block_on(invoke::<Query<u32, Source>>(1))
			.expect_err("ambient invocation should require a read scope");
		assert!(matches!(
			error.downcast_ref::<EngineError>(),
			Some(EngineError::OutsideReadScope),
		));
		assert!(error.to_string().contains("active compiler read scope"));
	}

	#[test]
	fn an_invocation_future_cannot_escape_its_read_scope() {
		let mut builder = Compiler::builder();
		builder.resolver(source);
		let compiler = builder.build().expect("compiler should build");

		let escaped = block_on(compiler.read(async || invoke::<Query<u32, Source>>(1)));
		let error = block_on(escaped).expect_err("escaped invocation should fail");
		assert!(matches!(
			error.downcast_ref::<EngineError>(),
			Some(EngineError::ClosedReadScope),
		));
		assert!(error.to_string().contains("already closed"));
	}

	#[test]
	fn missing_resolver_and_unknown_entity_are_structured_engine_errors() {
		let compiler = Compiler::builder().build().expect("compiler should build");

		let missing = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect_err("unregistered query should fail");
		assert!(matches!(
			missing.downcast_ref::<EngineError>(),
			Some(EngineError::MissingResolver(_)),
		));

		let unknown = Entity::<Source>::new(EntityId::new([99; 32]));
		let missing_entity = block_on(compiler.read(async || load(unknown).await))
			.expect_err("unknown entity should fail");
		assert!(matches!(
			missing_entity.downcast_ref::<EngineError>(),
			Some(EngineError::UnknownEntity { .. }),
		));
	}

	async fn cycle(input: Input<u32>) -> Result<Output<String>, ResolveError> {
		let value = input.into_inner();
		invoke::<Query<u32, String>>(value).await.map(Output::new)
	}

	#[test]
	fn recursive_invocation_is_reported_as_a_cycle() {
		let mut builder = Compiler::builder();
		builder.resolver(cycle);
		let compiler = builder.build().expect("compiler should build");

		let error = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect_err("recursive invocation should fail");
		assert!(error.is::<EngineError>());
		assert!(error.to_string().contains("resolver for query"));
		assert!(error
			.chain()
			.any(|cause| cause.to_string().contains("recursively")));
	}

	#[derive(Debug)]
	struct ResolverFailure;

	impl fmt::Display for ResolverFailure {
		fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
			formatter.write_str("resolver failed")
		}
	}

	impl std::error::Error for ResolverFailure {}

	async fn fail(_: Input<u32>) -> Result<Output<String>, ResolverFailure> {
		Err(ResolverFailure)
	}

	#[test]
	fn concrete_resolver_errors_remain_downcastable() {
		let mut builder = Compiler::builder();
		builder.resolver(fail);
		let compiler = builder.build().expect("compiler should build");

		let error =
			block_on(compiler.invoke::<Query<u32, String>>(1)).expect_err("resolver should fail");
		assert!(error.is::<ResolverFailure>());
		assert!(error.downcast_ref::<ResolverFailure>().is_some());
	}

	struct YieldOnce(bool);

	impl Future for YieldOnce {
		type Output = ();

		fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
			if self.0 {
				Poll::Ready(())
			} else {
				self.0 = true;
				context.waker().wake_by_ref();
				Poll::Pending
			}
		}
	}

	async fn increment(input: Input<u32>) -> Result<Output<u32>, Infallible> {
		Ok(Output::new(input.into_inner() + 1))
	}

	async fn migrate(input: Input<u32>) -> Result<Output<String>, ResolveError> {
		YieldOnce(false).await;
		let incremented = invoke::<Query<u32, u32>>(input.into_inner()).await?;
		Ok(Output::new(incremented.to_string()))
	}

	#[test]
	fn resolver_context_survives_suspension_and_thread_migration() {
		let mut builder = Compiler::builder();
		builder.resolver(increment);
		builder.resolver(migrate);
		let compiler = builder.build().expect("compiler should build");

		let output = block_on(compiler.read(async || {
			let mut future = Box::pin(invoke::<Query<u32, String>>(41));
			let waker = Waker::noop();
			let mut context = Context::from_waker(waker);
			assert!(future.as_mut().poll(&mut context).is_pending());

			std::thread::scope(|scope| {
				scope
					.spawn(move || block_on(future))
					.join()
					.expect("worker should not panic")
			})
		}))
		.expect("migrated query should resolve");

		assert_eq!(output, "42");
	}
}
