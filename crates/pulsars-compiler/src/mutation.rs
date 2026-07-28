use std::any::TypeId;
use std::error::Error;
use std::marker::PhantomData;
use std::sync::Arc;

use thiserror::Error;

use crate::revision::{ErasedServiceState, Revision, RevisionBuildError, RevisionDelta};
use crate::{Compiler, DependencyKey, Service, ServiceId};

/// Failure returned by [`Compiler::mutate`].
#[derive(Debug, Error)]
pub enum MutateError<E>
where
	E: Error + Send + Sync + 'static,
{
	/// The user callback rejected its staged changes.
	#[error("compiler mutation callback failed: {0}")]
	Callback(#[source] E),

	/// The successful callback could not be published.
	#[error("compiler mutation publication failed: {0}")]
	Publish(#[source] PublishError),
}

/// Failure while publishing one staged semantic revision.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PublishError {
	/// The revision publication sequence exhausted its numeric representation.
	#[error("compiler revision sequence overflowed")]
	SequenceOverflow,

	/// A staged operation named a service absent from the base revision.
	#[error("compiler service {0} is not registered in the base revision")]
	MissingService(ServiceId),

	/// A staged service state had an incompatible concrete Rust type.
	#[error("service {service} state changed Rust type from `{existing}` to `{incoming}`")]
	StateTypeMismatch {
		/// Durable identity of the affected service.
		service: ServiceId,
		/// Concrete state type registered in the base revision.
		existing: &'static str,
		/// Incompatible staged state type.
		incoming: &'static str,
	},
}

impl From<RevisionBuildError> for PublishError {
	fn from(error: RevisionBuildError) -> Self {
		match error {
			RevisionBuildError::SequenceOverflow => Self::SequenceOverflow,
			RevisionBuildError::MissingService(service) => Self::MissingService(service),
			RevisionBuildError::StateTypeMismatch {
				service,
				existing,
				incoming,
			} => Self::StateTypeMismatch {
				service,
				existing,
				incoming,
			},
		}
	}
}

/// Failure while staging one scoped service-state update.
#[derive(Debug, Error)]
pub enum ServiceUpdateError<E>
where
	E: Error + Send + Sync + 'static,
{
	/// No matching runtime service or revision-state slot is configured.
	#[error("compiler service {0} is not configured")]
	MissingService(ServiceId),

	/// The stored state did not match its registered concrete Rust type.
	#[error("revision state for compiler service {0} has an incompatible Rust type")]
	StateTypeMismatch(ServiceId),

	/// Mutable state was staged without identifying any affected observation.
	#[error("service {0} state update must invalidate at least one dependency key")]
	MissingInvalidation(ServiceId),

	/// The nested service callback rejected its candidate state and invalidations.
	#[error("service update callback failed: {0}")]
	Callback(#[source] E),
}

/// Private candidate used by one synchronous compiler mutation callback.
pub struct Mutation<'a> {
	compiler: &'a Compiler,
	base: Arc<Revision>,
	delta: RevisionDelta,
}

impl<'a> Mutation<'a> {
	pub(crate) fn new(compiler: &'a Compiler, base: Arc<Revision>) -> Self {
		Self {
			compiler,
			base,
			delta: RevisionDelta::default(),
		}
	}

	pub(crate) fn finish(self) -> RevisionDelta {
		self.delta
	}

	/// Invalidates one service-scoped dependency key in the candidate revision.
	pub fn invalidate<S, K>(&mut self, key: K)
	where
		S: Service,
		K: DependencyKey,
	{
		self
			.delta
			.invalidations
			.insert((S::SERVICE_ID, key.value_id()));
	}

	/// Stages one isolated update to a service's immutable revision state.
	pub fn update<S, F, R, E>(&mut self, callback: F) -> Result<R, ServiceUpdateError<E>>
	where
		S: Service,
		F: FnOnce(&mut ServiceUpdate<'_, S>) -> Result<R, E>,
		E: Error + Send + Sync + 'static,
	{
		let runtime = self
			.compiler
			.service::<S>()
			.ok_or(ServiceUpdateError::MissingService(S::SERVICE_ID))?;
		let state = match self.delta.states.get(&TypeId::of::<S>()) {
			Some(state) => state
				.typed::<S>()
				.ok_or(ServiceUpdateError::StateTypeMismatch(S::SERVICE_ID))?,
			None => self
				.base
				.state::<S>()
				.ok_or(ServiceUpdateError::MissingService(S::SERVICE_ID))?,
		};
		let mut update = ServiceUpdate {
			runtime,
			state: state.as_ref().clone(),
			state_changed: false,
			invalidations: Vec::new(),
			marker: PhantomData,
		};
		let output = callback(&mut update).map_err(ServiceUpdateError::Callback)?;
		if update.state_changed && update.invalidations.is_empty() {
			return Err(ServiceUpdateError::MissingInvalidation(S::SERVICE_ID));
		}

		if update.state_changed {
			self.delta.states.insert(
				TypeId::of::<S>(),
				ErasedServiceState::new::<S>(update.state),
			);
		}
		for key in update.invalidations {
			self.delta.invalidations.insert((S::SERVICE_ID, key));
		}
		Ok(output)
	}
}

/// Scoped mutable candidate for one service within a compiler mutation.
pub struct ServiceUpdate<'a, S: Service> {
	runtime: Arc<S>,
	state: S::State,
	state_changed: bool,
	invalidations: Vec<crate::ValueId>,
	marker: PhantomData<&'a mut Mutation<'a>>,
}

impl<S: Service> ServiceUpdate<'_, S> {
	/// Borrows the immutable runtime service logic and configuration.
	#[must_use]
	pub fn service(&self) -> &S {
		&self.runtime
	}

	/// Mutably borrows this nested update's private state candidate.
	pub fn state_mut(&mut self) -> &mut S::State {
		self.state_changed = true;
		&mut self.state
	}

	/// Invalidates one dependency key owned by this service.
	pub fn invalidate<K: DependencyKey>(&mut self, key: K) {
		self.invalidations.push(key.value_id());
	}
}

impl Compiler {
	/// Stages and atomically publishes one semantic compiler revision.
	pub async fn mutate<F, R, E>(&self, callback: F) -> Result<R, MutateError<E>>
	where
		F: FnOnce(&mut Mutation<'_>) -> Result<R, E> + Send,
		R: Send,
		E: Error + Send + Sync + 'static,
	{
		let _writer = self
			.inner
			.writer
			.lock()
			.unwrap_or_else(std::sync::PoisonError::into_inner);
		let base = self.current_revision();
		let mut mutation = Mutation::new(self, base.clone());
		let output = callback(&mut mutation).map_err(MutateError::Callback)?;
		let Some(revision) = base
			.successor(mutation.finish())
			.map_err(|error| MutateError::Publish(error.into()))?
		else {
			return Ok(output);
		};
		*self
			.inner
			.current
			.get()
			.expect("a completed compiler has an initial revision")
			.write()
			.unwrap_or_else(std::sync::PoisonError::into_inner) = revision;
		Ok(output)
	}
}

#[cfg(test)]
mod tests {
	use std::convert::Infallible;
	use std::fmt;
	use std::future::Future;
	use std::pin::pin;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::sync::Arc;
	use std::task::{Context, Poll, Waker};

	use super::{MutateError, Mutation, ServiceUpdateError};
	use crate::execution::{load, observe, OutputMaterializer, ResolutionDependency};
	use crate::{
		Artifact, Compiler, ContentId, DependencyKey, Entity, Input, InputValue, InvocationId, Output,
		OutputValue, PersistableValue, Query, QueryShape, ResolveError, SchemaId, Service,
		ServiceAccessError, ServiceId, ShapeId, ValueId, ValueIdentity, WeakCompiler,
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

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct EditorState(Arc<str>);

	impl ValueIdentity for EditorState {
		fn value_id(&self) -> ValueId {
			ValueId::scalar(b"pulsars/compiler/test/editor-state/v1", self.0.as_bytes())
		}
	}

	impl PersistableValue for EditorState {
		type DecodeError = std::string::FromUtf8Error;

		fn encode(&self) -> Vec<u8> {
			self.0.as_bytes().to_vec()
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			String::from_utf8(bytes.to_vec()).map(|value| Self(value.into()))
		}
	}

	struct Editor;

	impl Service for Editor {
		const SERVICE_ID: ServiceId = ServiceId::new([71; 32]);

		type Config = ();
		type State = EditorState;
		type Error = Infallible;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, EditorState(Arc::from("before"))))
		}
	}

	#[derive(Clone)]
	struct DocumentKey(u64);

	impl ValueIdentity for DocumentKey {
		fn value_id(&self) -> ValueId {
			ValueId::scalar(
				b"pulsars/compiler/test/document-key/v1",
				&self.0.to_le_bytes(),
			)
		}
	}

	impl DependencyKey for DocumentKey {}

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Source(Arc<str>);

	impl ValueIdentity for Source {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Source {
		const SCHEMA_ID: SchemaId = SchemaId::new([72; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl InputValue for Source {
		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;
	}

	impl OutputValue for Source {
		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;

		fn materialize(
			self,
			materializer: &mut OutputMaterializer<'_>,
		) -> Result<Self::Resolved, ResolveError> {
			materializer.artifact(self)
		}
	}

	fn compiler(runs: Arc<AtomicUsize>) -> Compiler {
		let resolver = move |input: Input<u64>| {
			let runs = runs.clone();
			async move {
				runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(input.into_inner());
				let text = observe::<Editor, _, _, _>(key, |_, state| state.0.clone())?;
				Ok::<_, ServiceAccessError>(Output::new(Source(text)))
			}
		};
		let mut builder = Compiler::builder();
		builder.service::<Editor>(None);
		builder.resolver(resolver);
		builder.build().expect("compiler should build")
	}

	fn set_text(
		mutation: &mut Mutation<'_>,
		text: &'static str,
	) -> Result<(), ServiceUpdateError<Infallible>> {
		mutation.update::<Editor, _, _, _>(|update| {
			*update.state_mut() = EditorState(Arc::from(text));
			update.invalidate(DocumentKey(1));
			Ok(())
		})
	}

	#[test]
	fn no_op_mutation_preserves_revision_identity() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.revision_id();

		let output = block_on(compiler.mutate(|mutation| {
			let value = mutation
				.update::<Editor, _, _, _>(|update| {
					let _runtime = update.service();
					Ok::<_, Infallible>(7)
				})
				.expect("read-only nested update should succeed");
			Ok::<_, Infallible>(value)
		}))
		.expect("no-op mutation should succeed");

		assert_eq!(output, 7);
		assert_eq!(compiler.revision_id(), before);
	}

	#[test]
	fn service_observation_requires_an_ambient_read_scope() {
		let error = observe::<Editor, _, _, _>(DocumentKey(1), |_, state| state.0.clone())
			.expect_err("service observation should require a read scope");

		assert!(matches!(error, ServiceAccessError::Context(_)));
	}

	#[derive(Debug)]
	struct CallbackFailure;

	impl fmt::Display for CallbackFailure {
		fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
			formatter.write_str("callback rejected candidate")
		}
	}

	impl std::error::Error for CallbackFailure {}

	#[test]
	fn callback_failure_discards_staged_state_and_invalidations() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.revision_id();

		let error = block_on(compiler.mutate(|mutation| {
			set_text(mutation, "discarded").expect("service update should stage");
			Err::<(), _>(CallbackFailure)
		}))
		.expect_err("outer callback should reject the candidate");

		assert!(matches!(error, MutateError::Callback(CallbackFailure)));
		assert_eq!(compiler.revision_id(), before);
		assert_eq!(
			compiler
				.current_revision()
				.state::<Editor>()
				.expect("editor state should exist")
				.0
				.as_ref(),
			"before",
		);
	}

	#[test]
	fn read_scope_pins_old_revision_while_mutation_publishes_new_state() {
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = compiler(runs.clone());
		let initial_revision = compiler.revision_id();

		let (first_entity, pinned_entity, before, pinned_after) = block_on(compiler.read(async || {
			let first = crate::invoke::<Query<u64, Source>>(1)
				.await
				.expect("initial source should resolve");
			let before = load(first).await.expect("initial source should load");

			compiler
				.mutate(|mutation| {
					set_text(mutation, "after").expect("service update should stage");
					Ok::<_, Infallible>(())
				})
				.await
				.expect("mutation should publish");
			assert_ne!(compiler.revision_id(), initial_revision);

			let pinned = crate::invoke::<Query<u64, Source>>(1)
				.await
				.expect("pinned source should remain resolved");
			let pinned_after = load(pinned).await.expect("pinned source should still load");
			(first, pinned, before, pinned_after)
		}));

		assert_eq!(first_entity, pinned_entity);
		assert_eq!(before.0.as_ref(), "before");
		assert_eq!(pinned_after.0.as_ref(), "before");
		assert_eq!(runs.load(Ordering::SeqCst), 1);

		let pulled = block_on(compiler.read(async || load(first_entity).await))
			.expect("loading an old handle should pull its producer in the new revision");
		assert_eq!(pulled.0.as_ref(), "after");
		assert_eq!(runs.load(Ordering::SeqCst), 2);

		let current_entity = block_on(compiler.invoke::<Query<u64, Source>>(1))
			.expect("new revision source should resolve");
		let current = block_on(compiler.read(async || load(current_entity).await))
			.expect("new revision source should load");
		assert_eq!(current_entity, first_entity);
		assert_eq!(current.0.as_ref(), "after");
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn service_observations_are_recorded_with_the_pinned_generation() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let revision = compiler.current_revision();
		block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("source should resolve");

		let invocation = InvocationId::of(Query::<u64, Source>::QUERY_ID, 1_u64.value_id());
		let memo = revision
			.execution
			.memo(
				invocation,
				Query::<u64, Source>::QUERY_ID,
				crate::ResolverImplementation::Ephemeral,
			)
			.expect("memo store should remain available")
			.expect("successful resolver should create a memo");
		let generation = revision
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("editor generation should exist");

		assert!(memo.dependencies.contains(&ResolutionDependency::Service {
			service: Editor::SERVICE_ID,
			key: DocumentKey(1).value_id(),
			generation,
		}));
	}

	#[test]
	fn one_mutation_batches_and_deduplicates_dependency_generations() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.current_revision();

		block_on(compiler.mutate(|mutation| {
			mutation.invalidate::<Editor, _>(DocumentKey(1));
			mutation.invalidate::<Editor, _>(DocumentKey(1));
			mutation.invalidate::<Editor, _>(DocumentKey(2));
			Ok::<_, Infallible>(())
		}))
		.expect("invalidations should publish");

		let after = compiler.current_revision();
		let first = after
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("first generation should exist");
		let second = after
			.generation::<Editor>(DocumentKey(2).value_id())
			.expect("second generation should exist");
		let untouched = after
			.generation::<Editor>(DocumentKey(3).value_id())
			.expect("default generation should exist");

		assert_ne!(after.id(), before.id());
		assert_eq!(after.sequence().get(), 1);
		assert_eq!(first, second);
		assert_eq!(first.revision(), after.sequence());
		assert_eq!(untouched.epoch(), first.epoch());
		assert_eq!(untouched.revision().get(), 0);
	}

	#[test]
	fn failed_nested_update_does_not_disturb_an_earlier_staged_update() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));

		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "kept").expect("first update should stage");
			let failed = mutation.update::<Editor, _, _, _>(|update| {
				*update.state_mut() = EditorState(Arc::from("discarded"));
				update.invalidate(DocumentKey(1));
				Err::<(), _>(CallbackFailure)
			});
			assert!(matches!(
				failed,
				Err(ServiceUpdateError::Callback(CallbackFailure))
			));
			Ok::<_, Infallible>(())
		}))
		.expect("earlier staged update should publish");

		assert_eq!(
			compiler
				.current_revision()
				.state::<Editor>()
				.expect("editor state should exist")
				.0
				.as_ref(),
			"kept",
		);
	}

	#[test]
	fn state_update_requires_at_least_one_invalidated_key() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.revision_id();

		let error = block_on(compiler.mutate(|mutation| {
			mutation.update::<Editor, _, _, _>(|update| {
				*update.state_mut() = EditorState(Arc::from("untracked"));
				Ok::<_, Infallible>(())
			})
		}))
		.expect_err("untracked state update should fail its callback");

		assert!(matches!(
			error,
			MutateError::Callback(ServiceUpdateError::MissingInvalidation(Editor::SERVICE_ID)),
		));
		assert_eq!(compiler.revision_id(), before);
	}

	#[test]
	fn concurrent_mutations_serialize_before_selecting_their_base_revision() {
		let compiler = Arc::new(compiler(Arc::new(AtomicUsize::new(0))));

		std::thread::scope(|scope| {
			for suffix in ["-a", "-b"] {
				let compiler = compiler.clone();
				scope.spawn(move || {
					block_on(compiler.mutate(|mutation| {
						mutation
							.update::<Editor, _, _, _>(|update| {
								let mut value = update.state_mut().0.to_string();
								value.push_str(suffix);
								*update.state_mut() = EditorState(value.into());
								update.invalidate(DocumentKey(1));
								Ok::<_, Infallible>(())
							})
							.expect("service update should stage");
						Ok::<_, Infallible>(())
					}))
					.expect("mutation should publish");
				});
			}
		});

		let state = compiler
			.current_revision()
			.state::<Editor>()
			.expect("editor state should exist");
		assert!(matches!(state.0.as_ref(), "before-a-b" | "before-b-a"));
		assert_eq!(compiler.current_revision().sequence().get(), 2);
	}

	#[test]
	fn mutation_future_is_send() {
		fn assert_send<T: Send>(_: T) {}

		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		assert_send(compiler.mutate(|_| Ok::<_, Infallible>(())));
	}
}
