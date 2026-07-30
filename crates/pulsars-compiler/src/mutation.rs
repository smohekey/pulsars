use std::any::TypeId;
use std::error::Error;
use std::sync::Arc;

use thiserror::Error;

use crate::revision::{ErasedServiceState, Revision, RevisionBuildError, RevisionDelta};
use crate::{
	Compiler, DependencyKey, HistoryError, MutableService, Observations, RevisionId, Service,
	ServiceId, StorageError,
};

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

	/// Durable history access, validation, or compatibility failed.
	#[error("compiler history synchronization failed: {source}")]
	History {
		/// Storage or compatibility failure.
		#[from]
		#[source]
		source: HistoryError,
	},

	/// Another writer published a revision after this mutation selected its base.
	#[error(
		"compiler revision publication conflicted: expected {expected}, \
		 candidate {candidate}, actual {actual}"
	)]
	Conflict {
		/// Revision against which the mutation callback staged its changes.
		expected: RevisionId,
		/// Complete candidate revision which was not published.
		candidate: RevisionId,
		/// Winning revision loaded and installed after the conflict.
		actual: RevisionId,
	},

	/// A publication conflict occurred and its winning revision could not be installed.
	#[error(
		"compiler revision publication conflicted and revision {actual} could not be loaded: \
		 {source}"
	)]
	ConflictRefresh {
		/// Revision against which the mutation callback staged its changes.
		expected: RevisionId,
		/// Complete candidate revision which was not published.
		candidate: RevisionId,
		/// Winning revision reported by storage.
		actual: RevisionId,
		/// Failure while loading or accepting the winning revision.
		#[source]
		source: HistoryError,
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
	#[error("service {0} state update must identify affected observations")]
	MissingInvalidation(ServiceId),

	/// The nested service callback rejected its candidate state and observation changes.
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
		self.delta.invalidate(S::SERVICE_ID, key.value_id());
	}

	/// Invalidates the complete observation namespace owned by one service.
	pub fn reset_observations<S: Service>(&mut self) {
		self.delta.reset_observations(S::SERVICE_ID);
	}

	/// Stages one isolated update to a service's immutable revision state.
	pub fn update<S, F, R, E>(&mut self, callback: F) -> Result<R, ServiceUpdateError<E>>
	where
		S: MutableService,
		F: FnOnce(&mut S::Update<'_>) -> Result<R, E>,
		E: Error + Send + Sync + 'static,
	{
		let runtime = self
			.compiler
			.service::<S>()
			.ok_or(ServiceUpdateError::MissingService(S::SERVICE_ID))?;
		let state_entry = match self.delta.states.get(&TypeId::of::<S>()) {
			Some(state) => state,
			None => self
				.base
				.state_entry::<S>()
				.ok_or(ServiceUpdateError::MissingService(S::SERVICE_ID))?,
		};
		let mut state = state_entry
			.typed::<S>()
			.ok_or(ServiceUpdateError::StateTypeMismatch(S::SERVICE_ID))?
			.as_ref()
			.clone();
		let before = state_entry.value_id;
		let mut invalidations = Vec::new();
		let mut reset = false;
		let output = {
			let observations = Observations::new(&mut invalidations, &mut reset);
			let mut update = runtime.update(&mut state, observations);
			callback(&mut update).map_err(ServiceUpdateError::Callback)?
		};
		let state = ErasedServiceState::new::<S>(state);
		let state_changed = state.value_id != before;
		if state_changed && invalidations.is_empty() && !reset {
			return Err(ServiceUpdateError::MissingInvalidation(S::SERVICE_ID));
		}

		if state_changed {
			self.delta.states.insert(TypeId::of::<S>(), state);
		}
		if reset {
			self.delta.reset_observations(S::SERVICE_ID);
		} else {
			for key in invalidations {
				self.delta.invalidate(S::SERVICE_ID, key);
			}
		}
		Ok(output)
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
		let _writer = self.inner.writer.acquire().await;
		let (base, _) = self
			.refresh_under_writer()
			.await
			.map_err(|source| MutateError::Publish(source.into()))?;
		let mut mutation = Mutation::new(self, base.clone());
		let output = callback(&mut mutation).map_err(MutateError::Callback)?;
		let Some(revision) = base
			.successor(mutation.finish())
			.map_err(|error| MutateError::Publish(error.into()))?
		else {
			return Ok(output);
		};
		self
			.store_revision(&revision)
			.await
			.map_err(|source| MutateError::Publish(source.into()))?;
		let expected = base.id();
		let candidate = revision.id();
		match self
			.compare_exchange_revision(Some(expected), candidate)
			.await
			.map_err(|source| MutateError::Publish(source.into()))?
		{
			crate::PublishOutcome::Published => {
				self.install_revision(revision);
				Ok(output)
			}
			crate::PublishOutcome::Conflict {
				actual: Some(actual),
			} => match self.load_revision(actual).await {
				Ok(winner) => {
					self.install_revision(winner);
					Err(MutateError::Publish(PublishError::Conflict {
						expected,
						candidate,
						actual,
					}))
				}
				Err(source) => Err(MutateError::Publish(PublishError::ConflictRefresh {
					expected,
					candidate,
					actual,
					source,
				})),
			},
			crate::PublishOutcome::Conflict { actual: None } => {
				let source = HistoryError::from(StorageError::protocol(format!(
					"compiler history rejected publication from {expected} to {candidate} \
					 while reporting an empty publication slot"
				)));
				Err(MutateError::Publish(source.into()))
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use std::convert::Infallible;
	use std::fmt;
	use std::future::Future;
	use std::pin::pin;
	use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
	use std::sync::Arc;
	use std::task::{Context, Poll, Waker};

	use super::{MutateError, Mutation, PublishError, ServiceUpdateError};
	use crate::execution::{load, observe, OutputMaterializer, ResolutionDependency};
	use crate::{
		Artifact, Compiler, ContentId, DependencyKey, EncodedRecord, Entity, HistoryError,
		ImplementationId, Input, InputValue, InvocationId, Many, MemoryStorage, MemoryStorageError,
		MutableService, Observations, Output, OutputValue, PersistableValue, Query, QueryShape,
		RecordKey, RefreshOutcome, ResolveError, RevisionId, SchemaId, Service, ServiceAccessError,
		ServiceId, Set, ShapeId, Storage, StorageCorruption, StoreOutcome, ValueId, ValueIdentity,
		WeakCompiler,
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
		const CODEC_ID: crate::CodecId =
			crate::CodecId::declared("pulsars/compiler/test/editor-state", 1);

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

	struct EditorUpdate<'a> {
		service: &'a Editor,
		state: &'a mut EditorState,
		observations: Observations<'a, Editor>,
	}

	impl EditorUpdate<'_> {
		fn service(&self) -> &Editor {
			self.service
		}

		fn set_text(&mut self, text: &'static str) {
			self.state.0 = Arc::from(text);
			self.observations.invalidate(DocumentKey(1));
		}

		fn set_text_without_invalidation(&mut self, text: &'static str) {
			self.state.0 = Arc::from(text);
		}

		fn replace_all(&mut self, text: &'static str) {
			self.state.0 = Arc::from(text);
			self.observations.reset();
		}

		fn append(&mut self, suffix: &str) {
			let mut value = self.state.0.to_string();
			value.push_str(suffix);
			self.state.0 = value.into();
			self.observations.invalidate(DocumentKey(1));
		}
	}

	impl MutableService for Editor {
		type Update<'a> = EditorUpdate<'a>;

		fn update<'a>(
			&'a self,
			state: &'a mut Self::State,
			observations: Observations<'a, Self>,
		) -> Self::Update<'a> {
			EditorUpdate {
				service: self,
				state,
				observations,
			}
		}
	}

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Source(Arc<str>);

	impl ValueIdentity for Source {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Source {
		type Persistence = crate::Transient;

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
		type Persistence = crate::ArtifactOutput;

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
		block_on(builder.build()).expect("compiler should build")
	}

	fn stored_compiler<S: Storage>(storage: S) -> Compiler {
		let mut builder = Compiler::builder();
		builder.storage(storage).service::<Editor>(None);
		block_on(builder.build()).expect("stored compiler should build")
	}

	#[derive(Clone)]
	struct LoadFailingStorage {
		inner: MemoryStorage,
		fail_loads: Arc<AtomicBool>,
	}

	impl Storage for LoadFailingStorage {
		type Error = MemoryStorageError;

		async fn load_record(&self, key: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
			if self.fail_loads.load(Ordering::SeqCst) {
				Ok(None)
			} else {
				self.inner.load_record(key).await
			}
		}

		async fn store_record(&self, record: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
			self.inner.store_record(record).await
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
			self.inner.current_revision().await
		}

		async fn compare_exchange_revision(
			&self,
			expected: Option<RevisionId>,
			next: RevisionId,
		) -> Result<crate::PublishOutcome, Self::Error> {
			self.inner.compare_exchange_revision(expected, next).await
		}
	}

	fn set_text(
		mutation: &mut Mutation<'_>,
		text: &'static str,
	) -> Result<(), ServiceUpdateError<Infallible>> {
		mutation.update::<Editor, _, _, _>(|update| {
			update.set_text(text);
			Ok(())
		})
	}

	fn pipeline(leaf_runs: Arc<AtomicUsize>, parent_runs: Arc<AtomicUsize>) -> Compiler {
		let leaf = move |input: Input<u64>| {
			let leaf_runs = leaf_runs.clone();
			async move {
				leaf_runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(input.into_inner());
				let text = observe::<Editor, _, _, _>(key, |_, state| state.0.clone())?;
				Ok::<_, ServiceAccessError>(Output::new(Source(text)))
			}
		};
		let parent = move |input: Input<u32>| {
			let parent_runs = parent_runs.clone();
			async move {
				parent_runs.fetch_add(1, Ordering::SeqCst);
				let source = crate::invoke::<Query<u64, Source>>(u64::from(input.into_inner())).await?;
				let source = load(source).await?;
				Ok::<_, ResolveError>(Output::new(source.0.to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.service::<Editor>(None);
		builder.resolver(leaf);
		builder.resolver(parent);
		block_on(builder.build()).expect("pipeline compiler should build")
	}

	fn optional_pipeline(leaf_runs: Arc<AtomicUsize>, parent_runs: Arc<AtomicUsize>) -> Compiler {
		let leaf = move |input: Input<u64>| {
			let leaf_runs = leaf_runs.clone();
			async move {
				leaf_runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(input.into_inner());
				let text = observe::<Editor, _, _, _>(key, |_, state| state.0.clone())?;
				let source = (text.as_ref() != "missing").then_some(Source(text));
				Ok::<_, ServiceAccessError>(Output::new(source))
			}
		};
		let parent = move |input: Input<u32>| {
			let parent_runs = parent_runs.clone();
			async move {
				parent_runs.fetch_add(1, Ordering::SeqCst);
				let source =
					crate::invoke::<Query<u64, Option<Source>>>(u64::from(input.into_inner())).await?;
				let value = match source {
					Some(source) => load(source).await?.0.to_string(),
					None => String::from("missing"),
				};
				Ok::<_, ResolveError>(Output::new(value))
			}
		};
		let mut builder = Compiler::builder();
		builder.service::<Editor>(None);
		builder.resolver(leaf);
		builder.resolver(parent);
		block_on(builder.build()).expect("optional pipeline compiler should build")
	}

	fn collection_pipeline(leaf_runs: Arc<AtomicUsize>, parent_runs: Arc<AtomicUsize>) -> Compiler {
		let leaf = move |input: Input<u64>| {
			let leaf_runs = leaf_runs.clone();
			async move {
				leaf_runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(input.into_inner());
				let text = observe::<Editor, _, _, _>(key, |_, state| state.0.clone())?;
				let present = text.as_ref() != "missing";
				let many = if present {
					Many::new(vec![Source(text.clone()), Source(text.clone())])
				} else {
					Many::new(Vec::new())
				};
				let set = if present {
					Set::new(vec![Source(text)])
				} else {
					Set::new(Vec::new())
				};
				Ok::<_, ServiceAccessError>(Output::new((many, set)))
			}
		};
		let parent = move |input: Input<u32>| {
			let parent_runs = parent_runs.clone();
			async move {
				parent_runs.fetch_add(1, Ordering::SeqCst);
				let (many, set) =
					crate::invoke::<Query<u64, (Many<Source>, Set<Source>)>>(u64::from(input.into_inner()))
						.await?;
				let mut values = Vec::new();
				for source in many.iter().chain(set.iter()) {
					values.push(load(*source).await?.0.to_string());
				}
				Ok::<_, ResolveError>(Output::new(values.join(",")))
			}
		};
		let mut builder = Compiler::builder();
		builder.service::<Editor>(None);
		builder.resolver(leaf);
		builder.resolver(parent);
		block_on(builder.build()).expect("collection pipeline compiler should build")
	}

	#[derive(Debug, thiserror::Error)]
	enum ConditionalFailure {
		#[error("leaf is unavailable in the current service state")]
		LeafUnavailable,

		#[error(transparent)]
		Resolve(#[from] ResolveError),

		#[error(transparent)]
		Service(#[from] ServiceAccessError),
	}

	fn conditional_pipeline(leaf_runs: Arc<AtomicUsize>, parent_runs: Arc<AtomicUsize>) -> Compiler {
		let leaf = move |input: Input<u64>| {
			let leaf_runs = leaf_runs.clone();
			async move {
				leaf_runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(input.into_inner());
				let text = observe::<Editor, _, _, _>(key, |_, state| state.0.clone())?;
				if text.as_ref() == "skip" {
					return Err(ConditionalFailure::LeafUnavailable);
				}
				Ok(Output::new(Source(text)))
			}
		};
		let parent = move |input: Input<u32>| {
			let parent_runs = parent_runs.clone();
			async move {
				parent_runs.fetch_add(1, Ordering::SeqCst);
				let key = DocumentKey(u64::from(input.into_inner()));
				let mode = observe::<Editor, _, _, _>(key.clone(), |_, state| state.0.clone())?;
				if mode.as_ref() == "skip" {
					return Ok::<_, ConditionalFailure>(Output::new(String::from("skipped")));
				}
				let source = crate::invoke::<Query<u64, Source>>(key.0).await?;
				let source = load(source).await?;
				Ok(Output::new(source.0.to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.service::<Editor>(None);
		builder.resolver(leaf);
		builder.resolver(parent);
		block_on(builder.build()).expect("conditional pipeline compiler should build")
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
	fn published_mutation_reopens_from_the_same_history() {
		let storage = MemoryStorage::new();
		let compiler = stored_compiler(storage.clone());
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "persisted").expect("service update should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("mutation should publish");
		let published = compiler.revision_id();

		let reopened = stored_compiler(storage);
		assert_eq!(reopened.revision_id(), published);
		assert_eq!(
			reopened
				.current_revision()
				.state::<Editor>()
				.expect("persisted editor state should hydrate")
				.0
				.as_ref(),
			"persisted",
		);
	}

	#[test]
	fn mutation_preflight_adopts_external_revision_before_callback() {
		let storage = MemoryStorage::new();
		let first = stored_compiler(storage.clone());
		let second = stored_compiler(storage.clone());

		block_on(first.mutate(|mutation| {
			set_text(mutation, "external").expect("external update should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("external update should publish");

		block_on(second.mutate(|mutation| {
			mutation
				.update::<Editor, _, _, _>(|editor| {
					editor.append("-local");
					Ok::<_, Infallible>(())
				})
				.expect("local update should stage against refreshed state");
			Ok::<_, Infallible>(())
		}))
		.expect("local update should publish after preflight");

		assert_eq!(
			second
				.current_revision()
				.state::<Editor>()
				.expect("refreshed editor state should exist")
				.0
				.as_ref(),
			"external-local",
		);
		assert_eq!(second.revision_id(), stored_compiler(storage).revision_id());
	}

	#[test]
	fn publication_conflict_installs_the_winning_revision_without_replaying_callback() {
		let storage = MemoryStorage::new();
		let loser = stored_compiler(storage.clone());
		let winner = stored_compiler(storage);
		let expected = loser.revision_id();
		let callback_runs = AtomicUsize::new(0);

		let error = block_on(loser.mutate(|mutation| {
			callback_runs.fetch_add(1, Ordering::SeqCst);
			set_text(mutation, "loser").expect("losing update should stage");
			block_on(winner.mutate(|mutation| {
				set_text(mutation, "winner").expect("winning update should stage");
				Ok::<_, Infallible>(())
			}))
			.expect("competing mutation should publish");
			Ok::<_, Infallible>(())
		}))
		.expect_err("stale candidate should lose publication");

		let MutateError::Publish(PublishError::Conflict {
			expected: conflict_expected,
			candidate,
			actual,
		}) = error
		else {
			panic!("unexpected mutation error");
		};
		assert_eq!(conflict_expected, expected);
		assert_eq!(actual, winner.revision_id());
		assert_ne!(candidate, expected);
		assert_ne!(candidate, actual);
		assert_eq!(loser.revision_id(), actual);
		assert_eq!(callback_runs.load(Ordering::SeqCst), 1);
		assert_eq!(
			loser
				.current_revision()
				.state::<Editor>()
				.expect("winning state should be installed")
				.0
				.as_ref(),
			"winner",
		);
	}

	#[test]
	fn failed_conflict_refresh_retains_the_prior_local_revision() {
		let storage = MemoryStorage::new();
		let fail_loads = Arc::new(AtomicBool::new(false));
		let loser = stored_compiler(LoadFailingStorage {
			inner: storage.clone(),
			fail_loads: fail_loads.clone(),
		});
		let winner = stored_compiler(storage);
		let expected = loser.revision_id();

		let error = block_on(loser.mutate(|mutation| {
			set_text(mutation, "loser").expect("losing update should stage");
			block_on(winner.mutate(|mutation| {
				set_text(mutation, "winner").expect("winning update should stage");
				Ok::<_, Infallible>(())
			}))
			.expect("competing mutation should publish");
			fail_loads.store(true, Ordering::SeqCst);
			Ok::<_, Infallible>(())
		}))
		.expect_err("winning revision should fail to refresh");

		let MutateError::Publish(PublishError::ConflictRefresh {
			expected: conflict_expected,
			candidate,
			actual,
			source: HistoryError::Storage(source),
		}) = error
		else {
			panic!("unexpected mutation error");
		};
		assert_eq!(conflict_expected, expected);
		assert_eq!(actual, winner.revision_id());
		assert_ne!(candidate, expected);
		assert_eq!(loser.revision_id(), expected);
		assert!(matches!(
			source.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::MissingRecord {
				key: RecordKey::Revision(missing),
			}) if *missing == actual,
		));
	}

	#[test]
	fn failed_preflight_refresh_does_not_invoke_the_callback() {
		let storage = MemoryStorage::new();
		let fail_loads = Arc::new(AtomicBool::new(false));
		let local = stored_compiler(LoadFailingStorage {
			inner: storage.clone(),
			fail_loads: fail_loads.clone(),
		});
		let external = stored_compiler(storage);
		let expected = local.revision_id();
		block_on(external.mutate(|mutation| {
			set_text(mutation, "external").expect("external update should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("external update should publish");
		fail_loads.store(true, Ordering::SeqCst);
		let callback_runs = AtomicUsize::new(0);

		let error = block_on(local.mutate(|_| {
			callback_runs.fetch_add(1, Ordering::SeqCst);
			Ok::<_, Infallible>(())
		}))
		.expect_err("preflight refresh should fail");

		assert!(matches!(
			error,
			MutateError::Publish(PublishError::History {
				source: HistoryError::Storage(ref source),
			}) if matches!(
				source.downcast_ref::<StorageCorruption>(),
				Some(StorageCorruption::MissingRecord {
					key: RecordKey::Revision(missing),
				}) if *missing == external.revision_id(),
			),
		));
		assert_eq!(callback_runs.load(Ordering::SeqCst), 0);
		assert_eq!(local.revision_id(), expected);
	}

	#[test]
	fn unchanged_refresh_does_not_load_revision_records() {
		let storage = MemoryStorage::new();
		let fail_loads = Arc::new(AtomicBool::new(false));
		let compiler = stored_compiler(LoadFailingStorage {
			inner: storage,
			fail_loads: fail_loads.clone(),
		});
		let current = compiler.revision_id();
		fail_loads.store(true, Ordering::SeqCst);

		let outcome = block_on(compiler.refresh()).expect("matching revision should not be loaded");

		assert_eq!(outcome, RefreshOutcome::Unchanged { current });
		assert_eq!(compiler.revision_id(), current);
	}

	#[test]
	fn refresh_installs_an_external_revision() {
		let storage = MemoryStorage::new();
		let local = stored_compiler(storage.clone());
		let external = stored_compiler(storage);
		let previous = local.revision_id();
		block_on(external.mutate(|mutation| {
			set_text(mutation, "external").expect("external update should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("external update should publish");
		let current = external.revision_id();

		let outcome = block_on(local.refresh()).expect("external revision should refresh");

		assert_eq!(outcome, RefreshOutcome::Updated { previous, current });
		assert_eq!(local.revision_id(), current);
		assert_eq!(
			local
				.current_revision()
				.state::<Editor>()
				.expect("refreshed editor state should exist")
				.0
				.as_ref(),
			"external",
		);
	}

	#[test]
	fn failed_refresh_retains_the_prior_local_revision() {
		let storage = MemoryStorage::new();
		let fail_loads = Arc::new(AtomicBool::new(false));
		let local = stored_compiler(LoadFailingStorage {
			inner: storage.clone(),
			fail_loads: fail_loads.clone(),
		});
		let external = stored_compiler(storage);
		let previous = local.revision_id();
		block_on(external.mutate(|mutation| {
			set_text(mutation, "external").expect("external update should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("external update should publish");
		fail_loads.store(true, Ordering::SeqCst);

		let error = block_on(local.refresh()).expect_err("external revision should fail to load");

		assert!(matches!(
			error,
			HistoryError::Storage(ref source) if matches!(
				source.downcast_ref::<StorageCorruption>(),
				Some(StorageCorruption::MissingRecord {
					key: RecordKey::Revision(missing),
				}) if *missing == external.revision_id(),
			),
		));
		assert_eq!(local.revision_id(), previous);
	}

	#[test]
	fn refresh_preserves_an_existing_read_scope_snapshot() {
		let storage = MemoryStorage::new();
		let local = stored_compiler(storage.clone());
		let external = stored_compiler(storage);
		let previous = local.revision_id();

		let (before, pinned_after, outcome) = block_on(local.read(async || {
			let before = observe::<Editor, _, _, _>(DocumentKey(1), |_, state| state.0.clone())
				.expect("initial state should be observable");
			external
				.mutate(|mutation| {
					set_text(mutation, "external").expect("external update should stage");
					Ok::<_, Infallible>(())
				})
				.await
				.expect("external update should publish");
			let outcome = local
				.refresh()
				.await
				.expect("external revision should refresh");
			let pinned_after = observe::<Editor, _, _, _>(DocumentKey(1), |_, state| state.0.clone())
				.expect("pinned state should remain observable");
			(before, pinned_after, outcome)
		}));
		let current = external.revision_id();

		assert_eq!(before.as_ref(), "before");
		assert_eq!(pinned_after.as_ref(), "before");
		assert_eq!(outcome, RefreshOutcome::Updated { previous, current });
		let newly_pinned = block_on(local.read(async || {
			observe::<Editor, _, _, _>(DocumentKey(1), |_, state| state.0.clone())
				.expect("refreshed state should be observable")
		}));
		assert_eq!(newly_pinned.as_ref(), "external");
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
			mutation.reset_observations::<Editor>();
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

		let retained_before_pull = compiler.stats().recipes;
		assert_eq!(first_entity, pinned_entity);
		assert_eq!(before.0.as_ref(), "before");
		assert_eq!(pinned_after.0.as_ref(), "before");
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		assert_eq!(retained_before_pull.invocations, 1);
		assert_eq!(retained_before_pull.entity_producers, 1);

		let pulled = block_on(compiler.read(async || load(first_entity).await))
			.expect("loading an old handle should pull its producer in the new revision");
		assert_eq!(pulled.0.as_ref(), "after");
		assert_eq!(runs.load(Ordering::SeqCst), 2);
		assert_eq!(compiler.stats().recipes, retained_before_pull);

		let current_entity = block_on(compiler.invoke::<Query<u64, Source>>(1))
			.expect("new revision source should resolve");
		let current = block_on(compiler.read(async || load(current_entity).await))
			.expect("new revision source should load");
		assert_eq!(current_entity, first_entity);
		assert_eq!(current.0.as_ref(), "after");
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn unrelated_invalidation_promotes_memo_and_entity_binding_without_rerunning() {
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = compiler(runs.clone());
		let initial =
			block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("initial source should resolve");

		block_on(compiler.mutate(|mutation| {
			mutation.invalidate::<Editor, _>(DocumentKey(2));
			Ok::<_, Infallible>(())
		}))
		.expect("unrelated invalidation should publish");

		let before = compiler.stats();
		let promoted =
			block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("unchanged source should promote");
		let loaded = block_on(compiler.read(async || load(promoted).await))
			.expect("promoted entity binding should be loadable");

		assert_eq!(promoted, initial);
		assert_eq!(loaded.0.as_ref(), "before");
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		let activity = compiler.stats().since(&before);
		assert_eq!(activity.resolution.requests, 1);
		assert_eq!(activity.resolution.predecessor_attempts, 1);
		assert_eq!(activity.resolution.predecessor_reuses, 1);
		assert_eq!(activity.resolution.resolver_runs, 0);
	}

	#[test]
	fn work_completed_late_by_a_pinned_predecessor_becomes_a_candidate() {
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = compiler(runs.clone());

		let predecessor = block_on(compiler.read(async || {
			compiler
				.mutate(|mutation| {
					mutation.invalidate::<Editor, _>(DocumentKey(2));
					Ok::<_, Infallible>(())
				})
				.await
				.expect("unrelated invalidation should publish");
			crate::invoke::<Query<u64, Source>>(1)
				.await
				.expect("pinned predecessor should finish its source")
		}));
		let promoted = block_on(compiler.invoke::<Query<u64, Source>>(1))
			.expect("late predecessor result should validate in the successor");

		assert_eq!(promoted, predecessor);
		assert_eq!(runs.load(Ordering::SeqCst), 1);
	}

	#[test]
	fn equal_leaf_output_cuts_off_parent_reexecution() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = pipeline(leaf_runs.clone(), parent_runs.clone());

		let first =
			block_on(compiler.invoke::<Query<u32, String>>(1)).expect("initial pipeline should resolve");
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "before").expect("equal state should still invalidate the leaf");
			Ok::<_, Infallible>(())
		}))
		.expect("equal-output mutation should publish");
		let second = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("pipeline should validate after equal leaf output");

		assert_eq!(first, "before");
		assert_eq!(second, first);
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 1);
	}

	#[test]
	fn changed_leaf_output_reexecutes_its_parent() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = pipeline(leaf_runs.clone(), parent_runs.clone());

		let first =
			block_on(compiler.invoke::<Query<u32, String>>(1)).expect("initial pipeline should resolve");
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "after").expect("changed state should invalidate the leaf");
			Ok::<_, Infallible>(())
		}))
		.expect("changed-output mutation should publish");
		let second =
			block_on(compiler.invoke::<Query<u32, String>>(1)).expect("changed pipeline should resolve");

		assert_eq!(first, "before");
		assert_eq!(second, "after");
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn disappeared_entity_dependency_makes_the_parent_candidate_stale() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = optional_pipeline(leaf_runs.clone(), parent_runs.clone());

		let first = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("initial optional pipeline should resolve");
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "missing")?;
			Ok::<_, ServiceUpdateError<Infallible>>(())
		}))
		.expect("entity-removing mutation should publish");
		let second = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("a disappeared dependency should rerun its parent");

		assert_eq!(first, "before");
		assert_eq!(second, "missing");
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn shortened_many_and_changed_set_membership_make_the_parent_candidate_stale() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = collection_pipeline(leaf_runs.clone(), parent_runs.clone());

		let first = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("initial collection pipeline should resolve");
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "missing")?;
			Ok::<_, ServiceUpdateError<Infallible>>(())
		}))
		.expect("collection-removing mutation should publish");
		let second = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("removed collection dependencies should rerun their parent");

		assert_eq!(first, "before,before,before");
		assert_eq!(second, "");
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn failed_dependency_validation_reruns_parent_from_scratch() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = conditional_pipeline(leaf_runs.clone(), parent_runs.clone());

		let first = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("initial conditional pipeline should resolve");
		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "skip").expect("skip state should invalidate the pipeline");
			Ok::<_, Infallible>(())
		}))
		.expect("skip mutation should publish");
		let second = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("parent should rerun and avoid the failed child");

		assert_eq!(first, "before");
		assert_eq!(second, "skipped");
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn validation_candidates_are_limited_to_the_immediate_predecessor_layer() {
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = compiler(runs.clone());
		block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("initial source should resolve");

		for key in [2, 3] {
			block_on(compiler.mutate(|mutation| {
				mutation.invalidate::<Editor, _>(DocumentKey(key));
				Ok::<_, Infallible>(())
			}))
			.expect("unrelated invalidation should publish");
		}
		block_on(compiler.invoke::<Query<u64, Source>>(1))
			.expect("source should rerun after skipping one candidate layer");

		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn observation_reset_invalidates_every_key_without_changing_service_state() {
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = compiler(runs.clone());
		let first =
			block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("initial source should resolve");

		block_on(compiler.mutate(|mutation| {
			mutation.reset_observations::<Editor>();
			Ok::<_, Infallible>(())
		}))
		.expect("observation reset should publish");
		let second =
			block_on(compiler.invoke::<Query<u64, Source>>(1)).expect("reset source should rerun");

		assert_eq!(second, first);
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn observation_reset_preserves_semantic_output_cutoff() {
		let leaf_runs = Arc::new(AtomicUsize::new(0));
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let compiler = pipeline(leaf_runs.clone(), parent_runs.clone());
		let first =
			block_on(compiler.invoke::<Query<u32, String>>(1)).expect("initial pipeline should resolve");

		block_on(compiler.mutate(|mutation| {
			mutation.reset_observations::<Editor>();
			Ok::<_, Infallible>(())
		}))
		.expect("observation reset should publish");
		let second = block_on(compiler.invoke::<Query<u32, String>>(1))
			.expect("pipeline should validate after equal reset output");

		assert_eq!(second, first);
		assert_eq!(leaf_runs.load(Ordering::SeqCst), 2);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 1);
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
	fn observation_reset_subsumes_keyed_invalidations_regardless_of_order() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		block_on(compiler.mutate(|mutation| {
			mutation.invalidate::<Editor, _>(DocumentKey(1));
			Ok::<_, Infallible>(())
		}))
		.expect("initial key invalidation should publish");
		let before = compiler.current_revision();
		let old = before
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("old generation should exist");

		block_on(compiler.mutate(|mutation| {
			mutation.invalidate::<Editor, _>(DocumentKey(1));
			mutation.reset_observations::<Editor>();
			mutation.invalidate::<Editor, _>(DocumentKey(2));
			mutation.reset_observations::<Editor>();
			Ok::<_, Infallible>(())
		}))
		.expect("canonical observation reset should publish");

		let after = compiler.current_revision();
		let first = after
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("first reset generation should exist");
		let second = after
			.generation::<Editor>(DocumentKey(2).value_id())
			.expect("second reset generation should exist");
		assert_eq!(after.sequence().get(), before.sequence().get() + 1);
		assert_ne!(first.epoch(), old.epoch());
		assert_eq!(first, second);
		assert_eq!(first.revision().get(), 0);
	}

	#[test]
	fn service_owned_reset_satisfies_state_change_tracking() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.current_revision();
		let old = before
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("old generation should exist");

		block_on(compiler.mutate(|mutation| {
			mutation
				.update::<Editor, _, _, _>(|editor| {
					editor.replace_all("after");
					Ok::<_, Infallible>(())
				})
				.expect("service-owned reset should stage");
			Ok::<_, Infallible>(())
		}))
		.expect("service-owned reset should publish");

		let after = compiler.current_revision();
		assert_eq!(
			after
				.state::<Editor>()
				.expect("editor state should exist")
				.0
				.as_ref(),
			"after",
		);
		let reset = after
			.generation::<Editor>(DocumentKey(1).value_id())
			.expect("reset generation should exist");
		assert_ne!(reset.epoch(), old.epoch());
		assert_eq!(reset.revision().get(), 0);
	}

	#[test]
	fn failed_nested_update_does_not_disturb_an_earlier_staged_update() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));

		block_on(compiler.mutate(|mutation| {
			set_text(mutation, "kept").expect("first update should stage");
			let failed = mutation.update::<Editor, _, _, _>(|update| {
				update.set_text("discarded");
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
	fn state_update_requires_affected_observations() {
		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		let before = compiler.revision_id();

		let error = block_on(compiler.mutate(|mutation| {
			mutation.update::<Editor, _, _, _>(|update| {
				update.set_text_without_invalidation("untracked");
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
								update.append(suffix);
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
	fn writer_operation_futures_are_send() {
		fn assert_send<T: Send>(_: T) {}

		let compiler = compiler(Arc::new(AtomicUsize::new(0)));
		assert_send(compiler.mutate(|_| Ok::<_, Infallible>(())));
		assert_send(compiler.refresh());
	}
}
