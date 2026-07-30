use std::any::{type_name, Any, TypeId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::future::{poll_fn, Future};
use std::marker::PhantomData;
use std::ops::AsyncFnOnce;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::task::{Context, Poll};

use thiserror::Error;

use crate::in_flight::{Claim, Followed, InFlightTable, Leader};
use crate::memo_cache::{entry_overhead, MemoCache, MemoLayer, DEFAULT_MEMO_BUDGET};
use crate::memo_persistence::{
	decode_memo, encode_memo, ArtifactBinding, DurableDependency, DurableMemo,
};
use crate::output_persistence::{
	artifact_hydrators, decode_output, encode_output, output_codec_id, ArtifactHydrator,
};
use crate::records::encode_artifact_record;
use crate::revision::Revision;
use crate::value::artifact_codec;
use crate::{
	Artifact, CodecId, Compiler, ContentActivity, ContentId, ContentUsage, DependencyGeneration,
	DependencyKey, EncodedRecord, Entity, EntityId, ImplementationId, Input, InputValue,
	InvocationId, OutputValue, QueryId, QueryShape, RecipeUsage, RecordKey, Resolver,
	ResolverImplementation, SchemaId, Service, ServiceAccessError, ServiceId, StoreOutcome, ValueId,
	ValueIdentity,
};

pub(crate) type ErasedValue = dyn Any + Send + Sync + 'static;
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

	/// A panic poisoned the immutable artifact content store.
	#[error("the immutable artifact content store was poisoned")]
	ContentStorePoisoned,

	/// A panic poisoned one revision's entity bindings.
	#[error("the revision's entity bindings were poisoned")]
	EntityStorePoisoned,

	/// A panic poisoned dependency capture for an active resolver.
	#[error("dependency capture for an active resolver was poisoned")]
	DependencyCapturePoisoned,

	/// A panic poisoned the stable invocation-recipe store.
	#[error("the stable invocation-recipe store was poisoned")]
	InvocationStorePoisoned,

	/// One stable entity identity was assigned to two producer invocations.
	#[error("artifact entity {entity} with schema {schema} has producers {existing} and {incoming}")]
	EntityProducerConflict {
		/// Artifact schema of the conflicting entity.
		schema: SchemaId,
		/// Stable entity identity.
		entity: EntityId,
		/// Previously registered producer invocation.
		existing: InvocationId,
		/// Conflicting producer invocation.
		incoming: InvocationId,
	},

	/// One invocation identity was registered with incompatible erased input types.
	#[error(
		"query invocation {invocation} was registered with both `{existing}` and `{incoming}` inputs"
	)]
	InvocationTypeConflict {
		/// Stable invocation identity.
		invocation: InvocationId,
		/// Previously registered resolved input type.
		existing: &'static str,
		/// Conflicting resolved input type.
		incoming: &'static str,
	},

	/// A recorded dependency named an invocation without a stable producer recipe.
	#[error("query invocation {0} has no registered producer recipe")]
	MissingInvocationRecipe(InvocationId),

	/// A recorded dependency named a service absent from the semantic revision.
	#[error("compiler service {0} has no observation generation in this revision")]
	MissingServiceObservation(ServiceId),

	/// Concurrent executions assigned different content to one revision-local entity.
	#[error(
		"artifact entity {entity} with schema {schema} resolved to both {existing} and {incoming}"
	)]
	EntityBindingConflict {
		/// Artifact schema of the conflicting entity.
		schema: SchemaId,
		/// Stable logical entity identity.
		entity: EntityId,
		/// Content installed by the first completed execution.
		existing: ContentId,
		/// Incompatible content produced by the competing execution.
		incoming: ContentId,
	},

	/// One resolver output declared the same logical entity more than once.
	#[error("resolver output contains duplicate artifact entity {entity} with schema {schema}")]
	DuplicateOutputEntity {
		/// Artifact schema of the duplicate entity.
		schema: SchemaId,
		/// Stable logical entity identity repeated by the output.
		entity: EntityId,
	},

	/// Concurrent executions produced incompatible memos for one invocation.
	#[error("query invocation {invocation} resolved to both {existing} and {incoming}")]
	MemoConflict {
		/// Stable invocation identity.
		invocation: InvocationId,
		/// Semantic output installed by the first completed execution.
		existing: ValueId,
		/// Incompatible semantic output produced by the competing execution.
		incoming: ValueId,
	},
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
	key: ContentKey,
	reclamation: Weak<ContentReclamationQueue>,
	value: Arc<ErasedValue>,
	type_id: TypeId,
	type_name: &'static str,
}

impl Drop for StoredContent {
	fn drop(&mut self) {
		if let Some(reclamation) = self.reclamation.upgrade() {
			reclamation.enqueue(self.key);
		}
	}
}

#[derive(Clone)]
struct EntityBinding {
	producer: InvocationId,
	content: ContentId,
	stored: Arc<StoredContent>,
}

#[derive(Default)]
struct StoredContents {
	schema_types: HashMap<SchemaId, (TypeId, &'static str)>,
	contents: HashMap<ContentKey, Weak<StoredContent>>,
	producers: HashMap<EntityKey, InvocationId>,
	activity: ContentActivity,
}

impl StoredContents {
	fn remove_expired(&mut self, expired: impl IntoIterator<Item = ContentKey>) {
		for key in expired {
			if self
				.contents
				.get(&key)
				.is_some_and(|stored| stored.strong_count() == 0)
				&& self.contents.remove(&key).is_some()
			{
				self.activity.reclaimed_keys = self.activity.reclaimed_keys.saturating_add(1);
			}
		}
	}
}

#[derive(Default)]
struct ContentReclamationQueue {
	state: Mutex<ContentReclamationState>,
}

#[derive(Default)]
struct ContentReclamationState {
	expired: Vec<ContentKey>,
	retired: u64,
	live: usize,
}

impl ContentReclamationQueue {
	fn admit(&self) {
		let mut state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		state.live = state.live.saturating_add(1);
	}

	fn enqueue(&self, key: ContentKey) {
		let mut state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		debug_assert!(state.live > 0);
		state.live = state.live.saturating_sub(1);
		state.retired = state.retired.saturating_add(1);
		state.expired.push(key);
	}

	fn drain(&self) -> Vec<ContentKey> {
		let mut state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		std::mem::take(&mut state.expired)
	}

	fn stats(&self) -> (u64, usize, usize) {
		let state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		(state.retired, state.expired.len(), state.live)
	}
}

#[derive(Clone)]
struct InvocationRecipe {
	query: QueryId,
	input_id: ValueId,
	input: Arc<ErasedValue>,
	input_type: TypeId,
	input_name: &'static str,
}

/// Weakly interned immutable artifact contents owned by live compiler revisions.
#[derive(Default)]
pub(crate) struct ContentStore {
	contents: RwLock<StoredContents>,
	invocations: RwLock<HashMap<InvocationId, InvocationRecipe>>,
	reclamation: Arc<ContentReclamationQueue>,
}

impl ContentStore {
	pub(crate) fn stats(&self) -> (ContentActivity, ContentUsage, RecipeUsage) {
		let contents = self
			.contents
			.read()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let invocations = self
			.invocations
			.read()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let (retired_allocations, queued_reclamations, live_allocations) = self.reclamation.stats();
		let mut activity = contents.activity;
		activity.retired_allocations = retired_allocations;
		(
			activity,
			ContentUsage {
				indexed_keys: contents.contents.len(),
				live_allocations,
				queued_reclamations,
			},
			RecipeUsage {
				invocations: invocations.len(),
				entity_producers: contents.producers.len(),
			},
		)
	}

	fn register_invocation<I>(
		&self,
		invocation: InvocationId,
		query: QueryId,
		input: I,
	) -> Result<InvocationRecipe, ResolveError>
	where
		I: ValueIdentity + Clone + Send + Sync + 'static,
	{
		let input_id = input.value_id();
		let mut invocations = self
			.invocations
			.write()
			.map_err(|_| ResolveError::engine(EngineError::InvocationStorePoisoned))?;
		if let Some(existing) = invocations.get(&invocation) {
			if existing.query != query || existing.input_type != TypeId::of::<I>() {
				return Err(ResolveError::engine(EngineError::InvocationTypeConflict {
					invocation,
					existing: existing.input_name,
					incoming: type_name::<I>(),
				}));
			}
			return Ok(existing.clone());
		}
		let recipe = InvocationRecipe {
			query,
			input_id,
			input: Arc::new(input),
			input_type: TypeId::of::<I>(),
			input_name: type_name::<I>(),
		};
		invocations.insert(invocation, recipe.clone());
		Ok(recipe)
	}

	fn invocation(&self, invocation: InvocationId) -> Result<Option<InvocationRecipe>, ResolveError> {
		Ok(
			self
				.invocations
				.read()
				.map_err(|_| ResolveError::engine(EngineError::InvocationStorePoisoned))?
				.get(&invocation)
				.cloned(),
		)
	}

	fn producer(
		&self,
		schema: SchemaId,
		entity: EntityId,
	) -> Result<Option<InvocationId>, ResolveError> {
		Ok(
			self
				.contents
				.read()
				.map_err(|_| ResolveError::engine(EngineError::ContentStorePoisoned))?
				.producers
				.get(&EntityKey { schema, entity })
				.copied(),
		)
	}
}

pub(crate) struct StagedArtifact {
	schema: SchemaId,
	entity: EntityId,
	producer: InvocationId,
	content: ContentId,
	record: Option<EncodedRecord>,
	value: Arc<ErasedValue>,
	type_id: TypeId,
	type_name: &'static str,
}

struct StagedPersistence {
	output_codec: CodecId,
	output: Arc<[u8]>,
	records: Vec<EncodedRecord>,
}

pub(crate) struct StagedResolution {
	resolution: ResolvedInvocation,
	artifacts: Vec<StagedArtifact>,
	persistence: Option<StagedPersistence>,
}

pub(crate) struct DecodedOutput {
	output: Arc<ErasedValue>,
	output_id: ValueId,
	output_weight: usize,
	artifacts: Vec<ArtifactHydrator>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct EntityObservation {
	pub(crate) schema: SchemaId,
	pub(crate) entity: EntityId,
	pub(crate) content: ContentId,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum ResolutionDependency {
	Entity(EntityObservation),
	Invocation {
		invocation: InvocationId,
		output: ValueId,
	},
	Service {
		service: ServiceId,
		key: ValueId,
		generation: DependencyGeneration,
	},
}

#[derive(Clone)]
pub(crate) struct ResolvedInvocation {
	output: Arc<ErasedValue>,
	output_id: ValueId,
	output_weight: usize,
	artifacts: Arc<[EntityObservation]>,
}

#[derive(Clone)]
pub(crate) struct ResolutionMemo {
	pub(crate) query: QueryId,
	pub(crate) implementation: ResolverImplementation,
	pub(crate) dependencies: Arc<[ResolutionDependency]>,
	pub(crate) resolution: ResolvedInvocation,
}

pub(crate) type ResolutionMemoCache = MemoCache<InvocationId, ResolutionMemo>;

impl ResolutionMemo {
	pub(crate) fn retained_weight(&self) -> usize {
		std::mem::size_of::<Self>()
			.saturating_add(entry_overhead::<InvocationId, Self>())
			.saturating_add(shared_allocation_size(
				self
					.dependencies
					.len()
					.saturating_mul(std::mem::size_of::<ResolutionDependency>()),
			))
			.saturating_add(shared_allocation_size(
				self
					.resolution
					.artifacts
					.len()
					.saturating_mul(std::mem::size_of::<EntityObservation>()),
			))
			.saturating_add(self.resolution.output_weight)
	}
}

struct DerivedState {
	entities: RwLock<HashMap<EntityKey, EntityBinding>>,
	memos: MemoLayer<InvocationId, ResolutionMemo>,
	in_flight: InFlightTable<InvocationId, Result<ResolvedInvocation, ResolveError>>,
}

impl DerivedState {
	fn new(cache: &Arc<ResolutionMemoCache>) -> Self {
		Self {
			entities: RwLock::new(HashMap::new()),
			memos: cache.layer(),
			in_flight: InFlightTable::default(),
		}
	}

	fn successor(&self) -> Self {
		Self {
			entities: RwLock::new(HashMap::new()),
			memos: self.memos.sibling(),
			in_flight: InFlightTable::default(),
		}
	}
}

/// Lazily populated derived state belonging to one immutable semantic revision.
pub(crate) struct ExecutionState {
	current: Arc<DerivedState>,
	candidate: Option<Arc<DerivedState>>,
}

impl Default for ExecutionState {
	fn default() -> Self {
		Self::new(Arc::new(ResolutionMemoCache::new(DEFAULT_MEMO_BUDGET)))
	}
}

impl ExecutionState {
	pub(crate) fn new(cache: Arc<ResolutionMemoCache>) -> Self {
		Self {
			current: Arc::new(DerivedState::new(&cache)),
			candidate: None,
		}
	}

	/// Starts a fresh local layer with only this revision's local results as candidates.
	pub(crate) fn successor(&self) -> Self {
		Self {
			current: Arc::new(self.current.successor()),
			candidate: Some(self.current.clone()),
		}
	}

	#[allow(
		clippy::too_many_arguments,
		reason = "the private commit boundary keeps every validated identity explicit"
	)]
	fn commit_resolution_as_leader(
		&self,
		content_store: &ContentStore,
		leader: &Leader<InvocationId, Result<ResolvedInvocation, ResolveError>>,
		invocation: InvocationId,
		staged: StagedResolution,
		dependencies: Arc<[ResolutionDependency]>,
		query: QueryId,
		implementation: ResolverImplementation,
	) -> Result<ResolvedInvocation, ResolveError> {
		assert_eq!(
			leader.key(),
			invocation,
			"a resolution may commit only under leadership of its invocation",
		);
		let StagedResolution {
			resolution,
			artifacts,
			persistence: _,
		} = staged;
		let memo = ResolutionMemo {
			query,
			implementation,
			dependencies,
			resolution,
		};

		let mut staged_types = HashMap::new();
		let mut staged_entities = HashMap::new();
		for artifact in &artifacts {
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
			let entity_key = EntityKey {
				schema: artifact.schema,
				entity: artifact.entity,
			};
			if staged_entities.insert(entity_key, ()).is_some() {
				return Err(ResolveError::engine(EngineError::DuplicateOutputEntity {
					schema: artifact.schema,
					entity: artifact.entity,
				}));
			}
		}

		let entities = self
			.current
			.entities
			.read()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?;
		for artifact in &artifacts {
			let entity_key = EntityKey {
				schema: artifact.schema,
				entity: artifact.entity,
			};
			if let Some(existing) = entities.get(&entity_key) {
				if existing.producer != artifact.producer {
					return Err(ResolveError::engine(EngineError::EntityProducerConflict {
						schema: artifact.schema,
						entity: artifact.entity,
						existing: existing.producer,
						incoming: artifact.producer,
					}));
				}
				if existing.content != artifact.content {
					return Err(ResolveError::engine(EngineError::EntityBindingConflict {
						schema: artifact.schema,
						entity: artifact.entity,
						existing: existing.content,
						incoming: artifact.content,
					}));
				}
			}
		}
		drop(entities);

		// Reject a deterministic duplicate-completion conflict before admitting
		// any content. The borrowed leader above makes it impossible for another
		// production commit of this invocation to race publication below.
		let existing_memo = self.current.memos.peek_if(invocation, |_| true);
		validate_memo(existing_memo.as_ref(), invocation, &memo)?;

		let bindings = {
			let mut contents = content_store
				.contents
				.write()
				.map_err(|_| ResolveError::engine(EngineError::ContentStorePoisoned))?;
			contents.remove_expired(content_store.reclamation.drain());

			for artifact in &artifacts {
				if let Some((existing_type, existing_name)) = contents.schema_types.get(&artifact.schema)
					&& *existing_type != artifact.type_id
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
				if let Some(existing) = contents.contents.get(&content_key).and_then(Weak::upgrade)
					&& existing.type_id != artifact.type_id
				{
					return Err(schema_type_conflict(
						artifact.schema,
						existing.type_name,
						artifact.type_name,
					));
				}
				let entity_key = EntityKey {
					schema: artifact.schema,
					entity: artifact.entity,
				};
				if let Some(existing) = contents.producers.get(&entity_key)
					&& *existing != artifact.producer
				{
					return Err(ResolveError::engine(EngineError::EntityProducerConflict {
						schema: artifact.schema,
						entity: artifact.entity,
						existing: *existing,
						incoming: artifact.producer,
					}));
				}
			}

			let mut bindings = Vec::with_capacity(artifacts.len());
			for artifact in artifacts {
				let content_key = ContentKey {
					schema: artifact.schema,
					content: artifact.content,
				};
				contents
					.schema_types
					.entry(artifact.schema)
					.or_insert((artifact.type_id, artifact.type_name));
				let stored = match contents.contents.get(&content_key).and_then(Weak::upgrade) {
					Some(stored) => {
						contents.activity.interner_reuses = contents.activity.interner_reuses.saturating_add(1);
						stored
					}
					None => {
						contents.activity.allocations = contents.activity.allocations.saturating_add(1);
						let stored = Arc::new(StoredContent {
							key: content_key,
							reclamation: Arc::downgrade(&content_store.reclamation),
							value: artifact.value,
							type_id: artifact.type_id,
							type_name: artifact.type_name,
						});
						content_store.reclamation.admit();
						contents
							.contents
							.insert(content_key, Arc::downgrade(&stored));
						stored
					}
				};
				let entity_key = EntityKey {
					schema: artifact.schema,
					entity: artifact.entity,
				};
				contents
					.producers
					.entry(entity_key)
					.or_insert(artifact.producer);
				bindings.push((
					entity_key,
					EntityBinding {
						producer: artifact.producer,
						content: artifact.content,
						stored,
					},
				));
			}
			bindings
		};

		// Content and producer reservations are complete before revision-local
		// publication. A competing invocation for one of these entities must now
		// fail against the producer reservation before it can publish a binding.
		let mut entities = self
			.current
			.entities
			.write()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?;
		let memo_write = self.current.memos.write(invocation);
		let existing = validate_memo(memo_write.existing(), invocation, &memo)
			.expect("exclusive invocation leadership makes a late memo conflict impossible");
		for (entity, binding) in bindings {
			entities.insert(entity, binding);
		}
		if let Some(existing) = existing {
			memo_write.touch();
			Ok(existing)
		} else {
			let resolution = memo.resolution.clone();
			let weight = memo.retained_weight();
			memo_write.insert(memo, weight);
			Ok(resolution)
		}
	}

	#[cfg(test)]
	fn commit_resolution(
		&self,
		content_store: &ContentStore,
		invocation: InvocationId,
		staged: StagedResolution,
		dependencies: Arc<[ResolutionDependency]>,
		query: QueryId,
		implementation: ResolverImplementation,
	) -> Result<ResolvedInvocation, ResolveError> {
		let leaders = InFlightTable::default();
		let Claim::Leader(leader) = leaders.claim(invocation) else {
			unreachable!("fresh test table always grants leadership");
		};
		self.commit_resolution_as_leader(
			content_store,
			&leader,
			invocation,
			staged,
			dependencies,
			query,
			implementation,
		)
	}

	fn load<T: Artifact>(&self, entity: Entity<T>) -> Result<(T, EntityObservation), ResolveError> {
		let entity_id = entity.id();
		let binding = self
			.current
			.entities
			.read()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?
			.get(&EntityKey {
				schema: T::SCHEMA_ID,
				entity: entity_id,
			})
			.cloned()
			.ok_or_else(|| {
				ResolveError::engine(EngineError::UnknownEntity {
					schema: T::SCHEMA_ID,
					entity: entity_id,
				})
			})?;
		let value = binding.stored.value.clone().downcast::<T>().map_err(|_| {
			schema_type_conflict(T::SCHEMA_ID, binding.stored.type_name, type_name::<T>())
		})?;
		Ok((
			value.as_ref().clone(),
			EntityObservation {
				schema: T::SCHEMA_ID,
				entity: entity_id,
				content: binding.content,
			},
		))
	}

	fn observation(
		&self,
		schema: SchemaId,
		entity: EntityId,
	) -> Result<EntityObservation, ResolveError> {
		self
			.observation_if_present(schema, entity)?
			.ok_or_else(|| ResolveError::engine(EngineError::UnknownEntity { schema, entity }))
	}

	fn observation_if_present(
		&self,
		schema: SchemaId,
		entity: EntityId,
	) -> Result<Option<EntityObservation>, ResolveError> {
		let binding = self
			.current
			.entities
			.read()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?
			.get(&EntityKey { schema, entity })
			.cloned();
		Ok(binding.map(|binding| EntityObservation {
			schema,
			entity,
			content: binding.content,
		}))
	}

	pub(crate) fn memo(
		&self,
		invocation: InvocationId,
		query: QueryId,
		implementation: ResolverImplementation,
	) -> Result<Option<ResolutionMemo>, ResolveError> {
		Ok(self.current.memos.get_if(invocation, |memo| {
			memo.query == query && memo.implementation == implementation
		}))
	}

	fn candidate_memo(
		&self,
		invocation: InvocationId,
		query: QueryId,
		implementation: ResolverImplementation,
	) -> Result<Option<ResolutionMemo>, ResolveError> {
		let Some(candidate) = &self.candidate else {
			return Ok(None);
		};
		Ok(candidate.memos.peek_if(invocation, |memo| {
			memo.query == query && memo.implementation == implementation
		}))
	}

	fn promote(
		&self,
		leader: &Leader<InvocationId, Result<ResolvedInvocation, ResolveError>>,
		invocation: InvocationId,
		memo: ResolutionMemo,
	) -> Result<ResolvedInvocation, ResolveError> {
		assert_eq!(
			leader.key(),
			invocation,
			"a candidate may be promoted only under leadership of its invocation",
		);
		let candidate = self
			.candidate
			.as_ref()
			.expect("a candidate memo came from a candidate derived-state layer");
		let candidate_entities = candidate
			.entities
			.read()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?;
		let mut current_entities = self
			.current
			.entities
			.write()
			.map_err(|_| ResolveError::engine(EngineError::EntityStorePoisoned))?;
		let memo_write = self.current.memos.write(invocation);

		for artifact in memo.resolution.artifacts.iter().copied() {
			let key = EntityKey {
				schema: artifact.schema,
				entity: artifact.entity,
			};
			let binding = candidate_entities.get(&key).cloned().ok_or_else(|| {
				ResolveError::engine(EngineError::UnknownEntity {
					schema: artifact.schema,
					entity: artifact.entity,
				})
			})?;
			if binding.producer != invocation || binding.content != artifact.content {
				return Err(ResolveError::engine(EngineError::EntityBindingConflict {
					schema: artifact.schema,
					entity: artifact.entity,
					existing: binding.content,
					incoming: artifact.content,
				}));
			}
			if let Some(existing) = current_entities.get(&key)
				&& existing.content != binding.content
			{
				return Err(ResolveError::engine(EngineError::EntityBindingConflict {
					schema: artifact.schema,
					entity: artifact.entity,
					existing: existing.content,
					incoming: binding.content,
				}));
			}
		}
		let existing = validate_memo(memo_write.existing(), invocation, &memo)?;
		for artifact in memo.resolution.artifacts.iter().copied() {
			let key = EntityKey {
				schema: artifact.schema,
				entity: artifact.entity,
			};
			let binding = candidate_entities
				.get(&key)
				.cloned()
				.expect("candidate bindings were validated before promotion");
			current_entities.insert(key, binding);
		}
		if let Some(existing) = existing {
			memo_write.touch();
			Ok(existing)
		} else {
			let resolution = memo.resolution.clone();
			let weight = memo.retained_weight();
			memo_write.insert(memo, weight);
			Ok(resolution)
		}
	}
}

fn validate_memo(
	existing: Option<&ResolutionMemo>,
	invocation: InvocationId,
	incoming: &ResolutionMemo,
) -> Result<Option<ResolvedInvocation>, ResolveError> {
	let Some(existing) = existing else {
		return Ok(None);
	};
	if existing.query != incoming.query
		|| existing.implementation != incoming.implementation
		|| existing.dependencies != incoming.dependencies
		|| existing.resolution.output_id != incoming.resolution.output_id
		|| existing.resolution.artifacts != incoming.resolution.artifacts
	{
		return Err(ResolveError::engine(EngineError::MemoConflict {
			invocation,
			existing: existing.resolution.output_id,
			incoming: incoming.resolution.output_id,
		}));
	}
	Ok(Some(existing.resolution.clone()))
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

fn resolved_output_weight<O: OutputValue>(value: &O::Resolved) -> usize {
	shared_allocation_size(std::mem::size_of_val(value).saturating_add(O::retained_heap_size(value)))
}

fn shared_allocation_size(payload: usize) -> usize {
	payload.saturating_add(2_usize.saturating_mul(std::mem::size_of::<usize>()))
}

/// Internal recursive output materializer used by [`OutputValue`] implementations.
#[doc(hidden)]
pub struct OutputMaterializer<'a> {
	invocation: InvocationId,
	path: Vec<u8>,
	staged: &'a mut Vec<StagedArtifact>,
	persist_artifacts: bool,
}

impl<'a> OutputMaterializer<'a> {
	fn root(
		invocation: InvocationId,
		staged: &'a mut Vec<StagedArtifact>,
		persist_artifacts: bool,
	) -> Self {
		Self {
			invocation,
			path: Vec::new(),
			staged,
			persist_artifacts,
		}
	}

	/// Materializes one artifact leaf at the current structural output path.
	pub fn artifact<T: Artifact>(&mut self, value: T) -> Result<Entity<T>, ResolveError> {
		let entity = EntityId::output(self.invocation, &self.path);
		let content = value.content_id();
		let record = self.persist_artifacts.then(|| {
			let codec =
				artifact_codec::<T>().expect("a durable output shape has durable artifact leaves");
			encode_artifact_record(&codec, &value)
		});
		self.staged.push(StagedArtifact {
			schema: T::SCHEMA_ID,
			entity,
			producer: self.invocation,
			content,
			record,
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
			invocation: self.invocation,
			path,
			staged: self.staged,
			persist_artifacts: self.persist_artifacts,
		}
	}
}

pub(crate) trait ErasedResolver: Send + Sync + 'static {
	fn durable_output_codec(&self) -> Option<CodecId>;

	fn decode_durable_output(&self, codec: CodecId, bytes: &[u8]) -> Option<DecodedOutput>;

	fn resolve(
		self: Arc<Self>,
		frame: AmbientFrame,
		invocation: InvocationId,
		input: Arc<ErasedValue>,
		persistence_requested: bool,
	) -> BoxFuture<Result<StagedResolution, ResolveError>>;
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
	fn durable_output_codec(&self) -> Option<CodecId> {
		output_codec_id::<Q::Output>()
	}

	fn decode_durable_output(&self, codec: CodecId, bytes: &[u8]) -> Option<DecodedOutput> {
		let resolved = decode_output::<Q::Output>(codec, bytes).ok()??;
		let output_id = resolved.value_id();
		let output_weight = resolved_output_weight::<Q::Output>(&resolved);
		let artifacts = artifact_hydrators::<Q::Output>(&resolved)?;
		Some(DecodedOutput {
			output: Arc::new(resolved),
			output_id,
			output_weight,
			artifacts,
		})
	}

	fn resolve(
		self: Arc<Self>,
		frame: AmbientFrame,
		invocation: InvocationId,
		input: Arc<ErasedValue>,
		persistence_requested: bool,
	) -> BoxFuture<Result<StagedResolution, ResolveError>> {
		let input = match input.downcast::<<Q::Input as InputValue>::Resolved>() {
			Ok(input) => input.as_ref().clone(),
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
		let resolver_frame = frame.clone();

		Box::pin(async move {
			let output = ScopedResolverFuture::new(future, resolver_frame).await?;
			let output = output.map_err(|error| ResolveError::resolver(Q::QUERY_ID, error))?;
			let persist_output = persistence_requested && output_codec_id::<Q::Output>().is_some();
			let mut staged = Vec::new();
			let mut materializer = OutputMaterializer::root(invocation, &mut staged, persist_output);
			let resolved = output.materialize(&mut materializer)?;
			let output_id = resolved.value_id();
			let output_weight = resolved_output_weight::<Q::Output>(&resolved);
			let artifacts: Arc<[EntityObservation]> = staged
				.iter()
				.map(|artifact| EntityObservation {
					schema: artifact.schema,
					entity: artifact.entity,
					content: artifact.content,
				})
				.collect();
			let persistence = persist_output.then(|| {
				let (output_codec, output) = encode_output::<Q::Output>(&resolved)
					.expect("a persistable output shape retains its codec");
				let records = staged
					.iter()
					.map(|artifact| {
						artifact
							.record
							.clone()
							.expect("a durable materialized artifact has a record")
					})
					.collect();
				StagedPersistence {
					output_codec,
					output,
					records,
				}
			});
			Ok(StagedResolution {
				resolution: ResolvedInvocation {
					output: Arc::new(resolved),
					output_id,
					output_weight,
					artifacts,
				},
				artifacts: staged,
				persistence,
			})
		})
	}
}

struct ReadScope {
	compiler: Compiler,
	revision: Arc<Revision>,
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
				dependencies: Mutex::new(BTreeSet::new()),
			})),
		})
	}

	fn observe(&self, dependency: ResolutionDependency) -> Result<(), ResolveError> {
		if let Some(invocation) = &self.invocation {
			invocation
				.dependencies
				.lock()
				.map_err(|_| ResolveError::engine(EngineError::DependencyCapturePoisoned))?
				.insert(dependency);
		}
		Ok(())
	}

	fn observe_resolution(
		&self,
		invocation: InvocationId,
		resolution: &ResolvedInvocation,
	) -> Result<(), ResolveError> {
		self.observe(ResolutionDependency::Invocation {
			invocation,
			output: resolution.output_id,
		})?;
		for artifact in resolution.artifacts.iter().copied() {
			self.observe(ResolutionDependency::Entity(artifact))?;
		}
		Ok(())
	}

	fn dependencies(&self) -> Result<Arc<[ResolutionDependency]>, ResolveError> {
		let Some(invocation) = &self.invocation else {
			return Ok(Arc::from([]));
		};
		let dependencies = invocation
			.dependencies
			.lock()
			.map_err(|_| ResolveError::engine(EngineError::DependencyCapturePoisoned))?
			.iter()
			.copied()
			.collect::<Vec<_>>();
		Ok(dependencies.into())
	}

	fn install(&self) -> AmbientGuard {
		AMBIENT.with(|ambient| ambient.borrow_mut().push(self.clone()));
		AmbientGuard
	}
}

struct InvocationFrame {
	id: InvocationId,
	parent: Option<Arc<InvocationFrame>>,
	dependencies: Mutex<BTreeSet<ResolutionDependency>>,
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
			revision: self.current_revision(),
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

fn validate_candidate(
	compiler: Compiler,
	frame: AmbientFrame,
	revision: Arc<Revision>,
	memo: ResolutionMemo,
) -> BoxFuture<Result<Option<ResolutionMemo>, ResolveError>> {
	Box::pin(async move {
		if !dependencies_are_current(compiler, frame, revision.clone(), memo.dependencies.clone())
			.await?
		{
			return Ok(None);
		}
		Ok(Some(memo))
	})
}

fn dependencies_are_current(
	compiler: Compiler,
	frame: AmbientFrame,
	revision: Arc<Revision>,
	dependencies: Arc<[ResolutionDependency]>,
) -> BoxFuture<Result<bool, ResolveError>> {
	Box::pin(async move {
		for dependency in dependencies.iter().copied() {
			match dependency {
				ResolutionDependency::Service {
					service,
					key,
					generation,
				} => {
					let current = revision
						.generation_for(service, key)
						.ok_or_else(|| ResolveError::engine(EngineError::MissingServiceObservation(service)))?;
					if current != generation {
						return Ok(false);
					}
				}
				ResolutionDependency::Invocation { invocation, output } => {
					let recipe = compiler
						.inner
						.contents
						.invocation(invocation)?
						.ok_or_else(|| {
							ResolveError::engine(EngineError::MissingInvocationRecipe(invocation))
						})?;
					let resolution = match resolve_invocation(&compiler, &frame, invocation, recipe).await {
						Ok(resolution) => resolution,
						Err(error) if error.is::<EngineError>() => return Err(error),
						Err(_) => return Ok(false),
					};
					if resolution.output_id != output {
						return Ok(false);
					}
				}
				ResolutionDependency::Entity(expected) => {
					let producer = compiler
						.inner
						.contents
						.producer(expected.schema, expected.entity)?
						.ok_or_else(|| {
							ResolveError::engine(EngineError::UnknownEntity {
								schema: expected.schema,
								entity: expected.entity,
							})
						})?;
					let recipe = compiler
						.inner
						.contents
						.invocation(producer)?
						.ok_or_else(|| ResolveError::engine(EngineError::MissingInvocationRecipe(producer)))?;
					match resolve_invocation(&compiler, &frame, producer, recipe).await {
						Ok(_) => {}
						Err(error) if error.is::<EngineError>() => return Err(error),
						Err(_) => return Ok(false),
					}
					let Some(current) = revision
						.execution
						.observation_if_present(expected.schema, expected.entity)?
					else {
						return Ok(false);
					};
					if current != expected {
						return Ok(false);
					}
				}
			}
		}
		Ok(true)
	})
}

struct DurableCandidateRequest<'a> {
	frame: &'a AmbientFrame,
	revision: Arc<Revision>,
	resolver: &'a Arc<dyn ErasedResolver>,
	invocation: InvocationId,
	recipe: &'a InvocationRecipe,
	implementation: ResolverImplementation,
	implementation_id: ImplementationId,
	output_codec: CodecId,
	leader: &'a Leader<InvocationId, Result<ResolvedInvocation, ResolveError>>,
}

async fn load_durable_candidate(
	compiler: &Compiler,
	request: DurableCandidateRequest<'_>,
) -> Option<ResolvedInvocation> {
	let bytes = compiler
		.inner
		.storage
		.load_memo_candidate(request.invocation, request.implementation_id)
		.await
		.ok()??;
	let memo = decode_memo(&bytes).ok()?;
	if memo.invocation != request.invocation
		|| memo.query != request.recipe.query
		|| memo.implementation != request.implementation_id
		|| memo.input != request.recipe.input_id
		|| memo.output_codec != request.output_codec
	{
		return None;
	}

	let mut decoded = request
		.resolver
		.decode_durable_output(memo.output_codec, &memo.output)?;
	if decoded.output_id != memo.output_identity {
		return None;
	}

	let dependencies: Arc<[ResolutionDependency]> = memo
		.dependencies
		.iter()
		.copied()
		.map(|dependency| match dependency {
			DurableDependency::Entity {
				schema,
				entity,
				content,
			} => ResolutionDependency::Entity(EntityObservation {
				schema,
				entity,
				content,
			}),
			DurableDependency::Invocation { invocation, output } => {
				ResolutionDependency::Invocation { invocation, output }
			}
			DurableDependency::Service {
				service,
				key,
				generation,
			} => ResolutionDependency::Service {
				service,
				key,
				generation,
			},
		})
		.collect();
	if !dependencies_are_current(
		compiler.clone(),
		request.frame.clone(),
		request.revision.clone(),
		dependencies.clone(),
	)
	.await
	.ok()?
	{
		return None;
	}

	let mut bindings = Vec::with_capacity(memo.artifacts.len());
	let mut records = BTreeMap::<RecordKey, (ContentId, ArtifactHydrator)>::new();
	for binding in memo.artifacts.iter().copied() {
		let index = decoded.artifacts.iter().position(|artifact| {
			artifact.schema == binding.schema && artifact.entity == binding.entity
		})?;
		let hydrator = decoded.artifacts.swap_remove(index);
		if decoded
			.artifacts
			.iter()
			.any(|artifact| artifact.schema == binding.schema && artifact.entity == binding.entity)
		{
			return None;
		}
		let key = hydrator.key(binding.content);
		if let Some((_, existing)) = records.get(&key) {
			if existing.type_id != hydrator.type_id {
				return None;
			}
		} else {
			records.insert(key, (binding.content, hydrator));
		}
		bindings.push((binding, key, hydrator));
	}
	for artifact in decoded.artifacts {
		compiler
			.inner
			.contents
			.producer(artifact.schema, artifact.entity)
			.ok()??;
		request
			.revision
			.execution
			.observation(artifact.schema, artifact.entity)
			.ok()?;
	}

	let mut hydrated = HashMap::with_capacity(records.len());
	for (key, (content, hydrator)) in records {
		let bytes = compiler.inner.storage.load_record(key).await.ok()??;
		compiler.inner.stats.record_loaded(bytes.len());
		let artifact = hydrator.hydrate(content, &bytes).ok()?;
		if artifact.type_id != hydrator.type_id {
			return None;
		}
		hydrated.insert(key, artifact);
	}

	let mut staged = Vec::with_capacity(bindings.len());
	for (binding, key, hydrator) in bindings {
		let artifact = hydrated.get(&key)?;
		if artifact.type_id != hydrator.type_id || artifact.type_name != hydrator.type_name {
			return None;
		}
		staged.push(StagedArtifact {
			schema: binding.schema,
			entity: binding.entity,
			producer: request.invocation,
			content: binding.content,
			record: None,
			value: artifact.value.clone(),
			type_id: artifact.type_id,
			type_name: artifact.type_name,
		});
	}

	let artifacts: Arc<[EntityObservation]> = memo
		.artifacts
		.iter()
		.map(|artifact| EntityObservation {
			schema: artifact.schema,
			entity: artifact.entity,
			content: artifact.content,
		})
		.collect();
	let staged = StagedResolution {
		resolution: ResolvedInvocation {
			output: decoded.output,
			output_id: decoded.output_id,
			output_weight: decoded.output_weight,
			artifacts,
		},
		artifacts: staged,
		persistence: None,
	};
	request
		.revision
		.execution
		.commit_resolution_as_leader(
			&compiler.inner.contents,
			request.leader,
			request.invocation,
			staged,
			dependencies,
			request.recipe.query,
			request.implementation,
		)
		.ok()
}

async fn resolve_invocation(
	compiler: &Compiler,
	frame: &AmbientFrame,
	invocation: InvocationId,
	recipe: InvocationRecipe,
) -> Result<ResolvedInvocation, ResolveError> {
	compiler.inner.stats.request();
	let child = frame.child(invocation)?;
	let resolver = compiler
		.inner
		.resolvers
		.get(&recipe.query)
		.ok_or_else(|| ResolveError::engine(EngineError::MissingResolver(recipe.query)))?;
	let implementation = resolver.implementation;
	let implementation_id = implementation.id(recipe.query);
	let resolver = resolver.resolver.clone();
	let revision = frame.scope()?.revision.clone();
	if let Some(memo) = revision
		.execution
		.memo(invocation, recipe.query, implementation)?
	{
		compiler.inner.stats.local_reuse();
		return Ok(memo.resolution);
	}

	loop {
		match revision.execution.current.in_flight.claim(invocation) {
			Claim::Leader(leader) => {
				let result = resolve_invocation_as_leader(
					compiler,
					&child,
					revision.clone(),
					&leader,
					invocation,
					&recipe,
					implementation,
					implementation_id,
					&resolver,
				)
				.await;
				leader.complete(result.clone());
				return result;
			}
			Claim::Follower(follower) => match follower.await {
				Followed::Completed(result) => {
					compiler.inner.stats.coalesced_completion();
					return result;
				}
				Followed::Abandoned => {
					if let Some(memo) = revision
						.execution
						.memo(invocation, recipe.query, implementation)?
					{
						compiler.inner.stats.local_reuse();
						return Ok(memo.resolution);
					}
				}
			},
		}
	}
}

#[allow(clippy::too_many_arguments)]
async fn resolve_invocation_as_leader(
	compiler: &Compiler,
	child: &AmbientFrame,
	revision: Arc<Revision>,
	leader: &Leader<InvocationId, Result<ResolvedInvocation, ResolveError>>,
	invocation: InvocationId,
	recipe: &InvocationRecipe,
	implementation: ResolverImplementation,
	implementation_id: Option<ImplementationId>,
	resolver: &Arc<dyn ErasedResolver>,
) -> Result<ResolvedInvocation, ResolveError> {
	// Close the race between the caller's fast-path lookup and claiming leadership.
	if let Some(memo) = revision
		.execution
		.memo(invocation, recipe.query, implementation)?
	{
		compiler.inner.stats.local_reuse();
		return Ok(memo.resolution);
	}
	if let Some(memo) = revision
		.execution
		.candidate_memo(invocation, recipe.query, implementation)?
	{
		compiler.inner.stats.predecessor_attempt();
		if let Some(memo) =
			validate_candidate(compiler.clone(), child.clone(), revision.clone(), memo).await?
		{
			let resolution = revision.execution.promote(leader, invocation, memo)?;
			compiler.inner.stats.predecessor_reuse();
			return Ok(resolution);
		}
	}
	if let (Some(implementation_id), Some(output_codec)) =
		(implementation_id, resolver.durable_output_codec())
	{
		compiler.inner.stats.durable_attempt();
		if let Some(resolution) = load_durable_candidate(
			compiler,
			DurableCandidateRequest {
				frame: child,
				revision: revision.clone(),
				resolver,
				invocation,
				recipe,
				implementation,
				implementation_id,
				output_codec,
				leader,
			},
		)
		.await
		{
			compiler.inner.stats.durable_reuse();
			return Ok(resolution);
		}
	}

	compiler.inner.stats.resolver_run();
	let mut staged = resolver
		.clone()
		.resolve(
			child.clone(),
			invocation,
			recipe.input.clone(),
			implementation_id.is_some(),
		)
		.await?;
	let persistence = staged.persistence.take();
	let dependencies = child.dependencies()?;
	let resolution = revision.execution.commit_resolution_as_leader(
		&compiler.inner.contents,
		leader,
		invocation,
		staged,
		dependencies.clone(),
		recipe.query,
		implementation,
	)?;
	if let (Some(implementation), Some(persistence)) = (implementation_id, persistence) {
		store_durable_resolution(
			compiler,
			DurableWrite {
				invocation,
				query: recipe.query,
				input: recipe.input_id,
				implementation,
				dependencies: &dependencies,
				resolution: &resolution,
				persistence,
			},
		)
		.await;
	}
	Ok(resolution)
}

struct DurableWrite<'a> {
	invocation: InvocationId,
	query: QueryId,
	input: ValueId,
	implementation: ImplementationId,
	dependencies: &'a [ResolutionDependency],
	resolution: &'a ResolvedInvocation,
	persistence: StagedPersistence,
}

async fn store_durable_resolution(compiler: &Compiler, write: DurableWrite<'_>) {
	let Some(records) = canonical_records(write.persistence.records) else {
		return;
	};
	let memo = DurableMemo {
		invocation: write.invocation,
		query: write.query,
		implementation: write.implementation,
		input: write.input,
		output_codec: write.persistence.output_codec,
		output_identity: write.resolution.output_id,
		dependencies: write
			.dependencies
			.iter()
			.copied()
			.map(|dependency| match dependency {
				ResolutionDependency::Entity(observation) => DurableDependency::Entity {
					schema: observation.schema,
					entity: observation.entity,
					content: observation.content,
				},
				ResolutionDependency::Invocation { invocation, output } => {
					DurableDependency::Invocation { invocation, output }
				}
				ResolutionDependency::Service {
					service,
					key,
					generation,
				} => DurableDependency::Service {
					service,
					key,
					generation,
				},
			})
			.collect(),
		artifacts: write
			.resolution
			.artifacts
			.iter()
			.map(|artifact| ArtifactBinding {
				schema: artifact.schema,
				entity: artifact.entity,
				content: artifact.content,
			})
			.collect(),
		output: write.persistence.output,
	};
	let Ok(memo) = encode_memo(&memo) else {
		return;
	};

	for record in records {
		match compiler.inner.storage.store_record(record).await {
			Ok(StoreOutcome::Stored | StoreOutcome::Unchanged) => {}
			Ok(StoreOutcome::Conflict) | Err(_) => return,
		}
	}
	let _ = compiler
		.inner
		.storage
		.store_memo_candidate(write.invocation, write.implementation, memo)
		.await;
}

fn canonical_records(mut records: Vec<EncodedRecord>) -> Option<Vec<EncodedRecord>> {
	records.sort_by_key(EncodedRecord::key);
	let mut canonical = Vec::<EncodedRecord>::with_capacity(records.len());
	for record in records {
		if let Some(previous) = canonical.last()
			&& previous.key() == record.key()
		{
			if previous.bytes() != record.bytes() {
				return None;
			}
			continue;
		}
		canonical.push(record);
	}
	Some(canonical)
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
		let recipe = compiler
			.inner
			.contents
			.register_invocation(invocation, Q::QUERY_ID, input)?;
		let resolution = resolve_invocation(&compiler, &frame, invocation, recipe).await?;
		let output = resolution
			.output
			.clone()
			.downcast::<<Q::Output as OutputValue>::Resolved>()
			.map_err(|_| {
				ResolveError::engine(EngineError::QueryTypeMismatch {
					query: Q::QUERY_ID,
					position: "output",
				})
			})?;
		frame.observe_resolution(invocation, &resolution)?;
		Ok(output.as_ref().clone())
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
		let loaded = scope.revision.execution.load(entity);
		drop(scope);
		let (value, observation) = match loaded {
			Ok(loaded) => loaded,
			Err(error)
				if matches!(
					error.downcast_ref::<EngineError>(),
					Some(EngineError::UnknownEntity { .. }),
				) =>
			{
				let Some(producer) = compiler
					.inner
					.contents
					.producer(T::SCHEMA_ID, entity.id())?
				else {
					return Err(error);
				};
				let Some(recipe) = compiler.inner.contents.invocation(producer)? else {
					return Err(error);
				};
				resolve_invocation(&compiler, &frame, producer, recipe).await?;
				let scope = frame.scope()?;
				scope.revision.execution.load(entity)?
			}
			Err(error) => return Err(error),
		};
		frame.observe(ResolutionDependency::Entity(observation))?;
		Ok(value)
	}
}

/// Reads one service observation from the current ambient revision.
pub fn observe<S, K, F, R>(key: K, callback: F) -> Result<R, ServiceAccessError>
where
	S: Service,
	K: DependencyKey,
	F: FnOnce(&S, &S::State) -> R,
{
	let frame = AmbientFrame::capture()?;
	let scope = frame.scope()?;
	let service = scope
		.compiler
		.service::<S>()
		.ok_or(ServiceAccessError::MissingService(S::SERVICE_ID))?;
	let state_entry = scope
		.revision
		.state_entry::<S>()
		.ok_or(ServiceAccessError::MissingService(S::SERVICE_ID))?;
	let state = state_entry
		.typed::<S>()
		.ok_or(ServiceAccessError::StateTypeMismatch(S::SERVICE_ID))?;
	let generation = scope
		.revision
		.generation::<S>(key.value_id())
		.ok_or(ServiceAccessError::MissingService(S::SERVICE_ID))?;
	drop(scope);

	frame.observe(ResolutionDependency::Service {
		service: S::SERVICE_ID,
		key: key.value_id(),
		generation,
	})?;
	Ok(callback(service.as_ref(), state.as_ref()))
}

#[cfg(test)]
mod tests {
	use std::any::{type_name, TypeId};
	use std::convert::Infallible;
	use std::fmt;
	use std::future::Future;
	use std::pin::{pin, Pin};
	use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
	use std::sync::{Arc, Mutex, Weak};
	use std::task::{Context, Poll, Waker};

	use super::{
		invoke, load, ContentKey, ContentStore, EngineError, EntityKey, EntityObservation,
		ExecutionState, OutputMaterializer, ResolutionDependency, ResolveError, ResolvedInvocation,
		StagedArtifact, StagedResolution,
	};
	use crate::memo_persistence::{decode_memo, encode_memo, DurableDependency};
	use crate::output_persistence::decode_output;
	use crate::{
		Artifact, ArtifactOutput, CodecId, Compiler, ContentId, DependencyGeneration, Durable,
		EncodedRecord, Entity, EntityId, ImplementationId, Input, InputValue, InvocationId, Many,
		MemoryStorage, MemoryStorageError, ObservationEpoch, Output, OutputValue, PersistableValue,
		PublishOutcome, Query, QueryShape, RecordKey, ResolverImplementation, RevisionId,
		RevisionSequence, SchemaId, ServiceId, Set, ShapeId, Storage, StoreOutcome, Transient,
		ValueDecodeError, ValueId, ValueIdentity,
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
				type Persistence = Transient;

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
		};
	}

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Source(Arc<str>);
	artifact!(Source, 11);

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct CachedArtifact(u8);

	impl ValueIdentity for CachedArtifact {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for CachedArtifact {
		type Persistence = Durable;

		const SCHEMA_ID: SchemaId = SchemaId::new([14; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(&[self.0])
		}
	}

	impl PersistableValue for CachedArtifact {
		const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/test/cached-artifact", 1);

		type DecodeError = ValueDecodeError;

		fn encode(&self) -> Vec<u8> {
			vec![self.0]
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			match bytes {
				[value] => Ok(Self(*value)),
				_ => Err(ValueDecodeError::InvalidLength {
					value: "cached artifact",
					expected: 1,
					actual: bytes.len(),
				}),
			}
		}
	}

	impl InputValue for CachedArtifact {
		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;
	}

	impl OutputValue for CachedArtifact {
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

	#[derive(Clone, Copy)]
	enum ArtifactWriteFailure {
		Conflict(usize),
		Error(usize),
	}

	#[derive(Clone, Copy)]
	enum ArtifactReadFailure {
		Missing,
		Error,
	}

	#[derive(Clone, Copy, Debug, Eq, PartialEq)]
	enum CacheWrite {
		Artifact(RecordKey),
		Memo,
	}

	#[derive(Clone)]
	struct RecordingStorage {
		inner: MemoryStorage,
		writes: Arc<Mutex<Vec<CacheWrite>>>,
		artifact_reads: Arc<Mutex<Vec<RecordKey>>>,
		memo_reads: Arc<AtomicUsize>,
		artifact_attempts: Arc<AtomicUsize>,
		artifact_failure: Option<ArtifactWriteFailure>,
		artifact_read_failure: Option<ArtifactReadFailure>,
		fail_memo_read: bool,
		fail_memo: bool,
	}

	impl RecordingStorage {
		fn new() -> Self {
			Self {
				inner: MemoryStorage::new(),
				writes: Arc::new(Mutex::new(Vec::new())),
				artifact_reads: Arc::new(Mutex::new(Vec::new())),
				memo_reads: Arc::new(AtomicUsize::new(0)),
				artifact_attempts: Arc::new(AtomicUsize::new(0)),
				artifact_failure: None,
				artifact_read_failure: None,
				fail_memo_read: false,
				fail_memo: false,
			}
		}

		fn artifact_failure(failure: ArtifactWriteFailure) -> Self {
			Self {
				artifact_failure: Some(failure),
				..Self::new()
			}
		}

		fn memo_failure() -> Self {
			Self {
				fail_memo: true,
				..Self::new()
			}
		}

		fn writes(&self) -> Vec<CacheWrite> {
			self
				.writes
				.lock()
				.expect("recording storage writes should remain readable")
				.clone()
		}

		fn artifact_reads(&self) -> Vec<RecordKey> {
			self
				.artifact_reads
				.lock()
				.expect("recording storage reads should remain readable")
				.clone()
		}
	}

	impl Storage for RecordingStorage {
		type Error = MemoryStorageError;

		async fn load_record(&self, key: RecordKey) -> Result<Option<Arc<[u8]>>, Self::Error> {
			if matches!(key, RecordKey::Artifact { .. }) {
				self
					.artifact_reads
					.lock()
					.map_err(|_| MemoryStorageError::Poisoned("test cache reads"))?
					.push(key);
				match self.artifact_read_failure {
					Some(ArtifactReadFailure::Missing) => return Ok(None),
					Some(ArtifactReadFailure::Error) => {
						return Err(MemoryStorageError::Poisoned("test artifact read"));
					}
					None => {}
				}
			}
			self.inner.load_record(key).await
		}

		async fn store_record(&self, record: EncodedRecord) -> Result<StoreOutcome, Self::Error> {
			if matches!(record.key(), RecordKey::Artifact { .. }) {
				self
					.writes
					.lock()
					.map_err(|_| MemoryStorageError::Poisoned("test cache writes"))?
					.push(CacheWrite::Artifact(record.key()));
				let attempt = self.artifact_attempts.fetch_add(1, Ordering::SeqCst);
				match self.artifact_failure {
					Some(ArtifactWriteFailure::Conflict(index)) if index == attempt => {
						return Ok(StoreOutcome::Conflict);
					}
					Some(ArtifactWriteFailure::Error(index)) if index == attempt => {
						return Err(MemoryStorageError::Poisoned("test artifact write"));
					}
					_ => {}
				}
			}
			self.inner.store_record(record).await
		}

		async fn load_memo_candidate(
			&self,
			invocation: InvocationId,
			implementation: ImplementationId,
		) -> Result<Option<Arc<[u8]>>, Self::Error> {
			self.memo_reads.fetch_add(1, Ordering::SeqCst);
			if self.fail_memo_read {
				return Err(MemoryStorageError::Poisoned("test memo read"));
			}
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
				.writes
				.lock()
				.map_err(|_| MemoryStorageError::Poisoned("test cache writes"))?
				.push(CacheWrite::Memo);
			if self.fail_memo {
				return Err(MemoryStorageError::Poisoned("test memo write"));
			}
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
		) -> Result<PublishOutcome, Self::Error> {
			self.inner.compare_exchange_revision(expected, next).await
		}
	}

	fn staged_sources(
		invocation: InvocationId,
		output: EntityId,
		artifacts: &[(EntityId, &'static str)],
	) -> StagedResolution {
		let mut staged = Vec::new();
		let mut observations = Vec::new();
		for (entity, text) in artifacts {
			let value = Source(Arc::from(*text));
			let content = value.content_id();
			staged.push(StagedArtifact {
				schema: Source::SCHEMA_ID,
				entity: *entity,
				producer: invocation,
				content,
				record: None,
				value: Arc::new(value),
				type_id: TypeId::of::<Source>(),
				type_name: type_name::<Source>(),
			});
			observations.push(EntityObservation {
				schema: Source::SCHEMA_ID,
				entity: *entity,
				content,
			});
		}
		let output = Entity::<Source>::new(output);
		StagedResolution {
			resolution: ResolvedInvocation {
				output: Arc::new(output),
				output_id: output.value_id(),
				output_weight: super::resolved_output_weight::<Source>(&output),
				artifacts: observations.into(),
			},
			artifacts: staged,
			persistence: None,
		}
	}

	#[test]
	fn local_resolution_commit_is_idempotent_and_conflict_atomic() {
		let contents = ContentStore::default();
		let execution = ExecutionState::default();
		let query = Query::<u32, Source>::QUERY_ID;
		let invocation = InvocationId::of(query, 1_u32.value_id());
		let first_entity = EntityId::output(invocation, &[1]);
		let extra_entity = EntityId::output(invocation, &[2]);

		let first = execution
			.commit_resolution(
				&contents,
				invocation,
				staged_sources(invocation, first_entity, &[(first_entity, "first")]),
				Arc::from([]),
				query,
				ResolverImplementation::Ephemeral,
			)
			.expect("first resolution should commit");
		let repeated = execution
			.commit_resolution(
				&contents,
				invocation,
				staged_sources(invocation, first_entity, &[(first_entity, "first")]),
				Arc::from([]),
				query,
				ResolverImplementation::Ephemeral,
			)
			.expect("identical completion should be idempotent");
		assert_eq!(first.output_id, repeated.output_id);

		let memo_conflict = match execution.commit_resolution(
			&contents,
			invocation,
			staged_sources(
				invocation,
				first_entity,
				&[(first_entity, "first"), (extra_entity, "extra")],
			),
			Arc::from([]),
			query,
			ResolverImplementation::Ephemeral,
		) {
			Ok(_) => panic!("different artifact set should conflict with the completed memo"),
			Err(error) => error,
		};
		assert!(matches!(
			memo_conflict.downcast_ref::<EngineError>(),
			Some(EngineError::MemoConflict {
				invocation: conflict,
				..
			}) if *conflict == invocation,
		));
		assert!(matches!(
			execution.observation(Source::SCHEMA_ID, extra_entity),
			Err(ref error)
				if matches!(
					error.downcast_ref::<EngineError>(),
					Some(EngineError::UnknownEntity { entity, .. }) if *entity == extra_entity,
				),
		));
		assert_eq!(
			contents
				.producer(Source::SCHEMA_ID, extra_entity)
				.expect("producer store should remain readable"),
			None,
		);
		assert!(!contents
			.contents
			.read()
			.expect("content store should remain readable")
			.contents
			.contains_key(&ContentKey {
				schema: Source::SCHEMA_ID,
				content: ContentId::of_bytes(b"extra"),
			}));

		let other = InvocationId::of(query, 2_u32.value_id());
		let binding_conflict = match execution.commit_resolution(
			&contents,
			other,
			staged_sources(other, first_entity, &[(first_entity, "conflicting")]),
			Arc::from([]),
			query,
			ResolverImplementation::Ephemeral,
		) {
			Ok(_) => panic!("another producer cannot replace the existing entity binding"),
			Err(error) => error,
		};
		assert!(matches!(
			binding_conflict.downcast_ref::<EngineError>(),
			Some(EngineError::EntityProducerConflict {
				entity,
				existing,
				incoming,
				..
			}) if *entity == first_entity && *existing == invocation && *incoming == other,
		));
		assert!(execution
			.memo(other, query, ResolverImplementation::Ephemeral)
			.expect("memo store should remain readable")
			.is_none());
		assert!(!contents
			.contents
			.read()
			.expect("content store should remain readable")
			.contents
			.contains_key(&ContentKey {
				schema: Source::SCHEMA_ID,
				content: ContentId::of_bytes(b"conflicting"),
			}));
		assert_eq!(
			execution
				.observation(Source::SCHEMA_ID, first_entity)
				.expect("first binding should remain installed")
				.content,
			ContentId::of_bytes(b"first"),
		);
	}

	#[test]
	fn duplicate_staged_entities_are_rejected_before_any_commit_side_effect() {
		let contents = ContentStore::default();
		let execution = ExecutionState::default();
		let query = Query::<u32, Source>::QUERY_ID;
		let invocation = InvocationId::of(query, 1_u32.value_id());
		let entity = EntityId::output(invocation, &[1]);

		let error = match execution.commit_resolution(
			&contents,
			invocation,
			staged_sources(invocation, entity, &[(entity, "first"), (entity, "second")]),
			Arc::from([]),
			query,
			ResolverImplementation::Ephemeral,
		) {
			Ok(_) => panic!("one staged resolution may bind a logical entity only once"),
			Err(error) => error,
		};
		assert!(matches!(
			error.downcast_ref::<EngineError>(),
			Some(EngineError::DuplicateOutputEntity {
				schema,
				entity: duplicate,
			}) if *schema == Source::SCHEMA_ID && *duplicate == entity,
		));
		assert!(execution
			.memo(invocation, query, ResolverImplementation::Ephemeral)
			.expect("memo store should remain readable")
			.is_none());
		assert!(matches!(
			execution.observation(Source::SCHEMA_ID, entity),
			Err(ref error)
				if matches!(
					error.downcast_ref::<EngineError>(),
					Some(EngineError::UnknownEntity { .. }),
				),
		));
		assert_eq!(
			contents
				.producer(Source::SCHEMA_ID, entity)
				.expect("producer store should remain readable"),
			None,
		);
		let (activity, usage, recipes) = contents.stats();
		assert_eq!(activity.allocations, 0);
		assert_eq!(activity.interner_reuses, 0);
		assert_eq!(usage.indexed_keys, 0);
		assert_eq!(recipes.entity_producers, 0);
	}

	#[test]
	fn authoritative_content_is_weakly_interned_and_revision_owned() {
		let contents = ContentStore::default();
		let query = Query::<u32, Source>::QUERY_ID;
		let first_invocation = InvocationId::of(query, 1_u32.value_id());
		let first_entity = EntityId::output(first_invocation, &[1]);
		let second_entity = EntityId::output(first_invocation, &[2]);
		let orphan_entity = EntityId::output(first_invocation, &[3]);
		let content = ContentId::of_bytes(b"shared");
		let content_key = ContentKey {
			schema: Source::SCHEMA_ID,
			content,
		};
		let orphan_key = ContentKey {
			schema: Source::SCHEMA_ID,
			content: ContentId::of_bytes(b"orphan"),
		};
		let first_execution = ExecutionState::default();

		first_execution
			.commit_resolution(
				&contents,
				first_invocation,
				staged_sources(
					first_invocation,
					first_entity,
					&[
						(first_entity, "shared"),
						(second_entity, "shared"),
						(orphan_entity, "orphan"),
					],
				),
				Arc::from([]),
				query,
				ResolverImplementation::Ephemeral,
			)
			.expect("first resolution should commit");

		{
			let entities = first_execution
				.current
				.entities
				.read()
				.expect("entity bindings should remain readable");
			let first = entities
				.get(&EntityKey {
					schema: Source::SCHEMA_ID,
					entity: first_entity,
				})
				.expect("first entity should be bound");
			let second = entities
				.get(&EntityKey {
					schema: Source::SCHEMA_ID,
					entity: second_entity,
				})
				.expect("second entity should be bound");
			assert!(Arc::ptr_eq(&first.stored, &second.stored));
		}
		let first_allocation = contents
			.contents
			.read()
			.expect("content interner should remain readable")
			.contents
			.get(&content_key)
			.expect("shared content should be interned")
			.clone();
		assert!(first_allocation.upgrade().is_some());
		let (activity, usage, recipes) = contents.stats();
		assert_eq!(activity.interner_reuses, 1);
		assert_eq!(activity.allocations, 2);
		assert_eq!(activity.retired_allocations, 0);
		assert_eq!(activity.reclaimed_keys, 0);
		assert_eq!(usage.indexed_keys, 2);
		assert_eq!(usage.live_allocations, 2);
		assert_eq!(usage.queued_reclamations, 0);
		assert_eq!(recipes.invocations, 0);
		assert_eq!(recipes.entity_producers, 3);

		drop(first_execution);
		assert!(first_allocation.upgrade().is_none());
		assert!(contents
			.contents
			.read()
			.expect("content interner should remain readable")
			.contents
			.contains_key(&orphan_key));
		let (activity, usage, _) = contents.stats();
		assert_eq!(activity.retired_allocations, 2);
		assert_eq!(usage.live_allocations, 0);
		assert_eq!(usage.queued_reclamations, 2);
		assert_eq!(
			contents
				.producer(Source::SCHEMA_ID, first_entity)
				.expect("producer store should remain readable"),
			Some(first_invocation),
		);

		let replacement_execution = ExecutionState::default();
		let replacement_invocation = InvocationId::of(query, 2_u32.value_id());
		let replacement_entity = EntityId::output(replacement_invocation, &[1]);
		replacement_execution
			.commit_resolution(
				&contents,
				replacement_invocation,
				staged_sources(
					replacement_invocation,
					replacement_entity,
					&[(replacement_entity, "shared")],
				),
				Arc::from([]),
				query,
				ResolverImplementation::Ephemeral,
			)
			.expect("recreated content should commit");
		let replacement_allocation = contents
			.contents
			.read()
			.expect("content interner should remain readable")
			.contents
			.get(&content_key)
			.expect("recreated content should replace the dead weak entry")
			.clone();
		assert!(!Weak::ptr_eq(&first_allocation, &replacement_allocation));
		assert!(replacement_allocation.upgrade().is_some());
		assert!(!contents
			.contents
			.read()
			.expect("content interner should remain readable")
			.contents
			.contains_key(&orphan_key));
		let (activity, usage, recipes) = contents.stats();
		assert_eq!(activity.interner_reuses, 1);
		assert_eq!(activity.allocations, 3);
		assert_eq!(activity.retired_allocations, 2);
		assert_eq!(activity.reclaimed_keys, 2);
		assert_eq!(usage.indexed_keys, 1);
		assert_eq!(usage.live_allocations, 1);
		assert_eq!(usage.queued_reclamations, 0);
		assert_eq!(recipes.entity_producers, 4);

		contents
			.reclamation
			.state
			.lock()
			.expect("reclamation queue should remain available")
			.expired
			.push(content_key);
		let cleanup_execution = ExecutionState::default();
		let cleanup_invocation = InvocationId::of(query, 3_u32.value_id());
		let cleanup_entity = EntityId::output(cleanup_invocation, &[1]);
		cleanup_execution
			.commit_resolution(
				&contents,
				cleanup_invocation,
				staged_sources(
					cleanup_invocation,
					cleanup_entity,
					&[(cleanup_entity, "other")],
				),
				Arc::from([]),
				query,
				ResolverImplementation::Ephemeral,
			)
			.expect("cleanup-triggering content should commit");
		let retained_allocation = contents
			.contents
			.read()
			.expect("content interner should remain readable")
			.contents
			.get(&content_key)
			.expect("a queued key must not remove its live replacement")
			.clone();
		assert!(Weak::ptr_eq(&replacement_allocation, &retained_allocation));
		let (activity, usage, _) = contents.stats();
		assert_eq!(activity.allocations, 4);
		assert_eq!(activity.reclaimed_keys, 2);
		assert_eq!(usage.indexed_keys, 2);
		assert_eq!(usage.live_allocations, 2);
		assert_eq!(usage.queued_reclamations, 0);

		drop(cleanup_execution);
		drop(replacement_execution);
		assert!(replacement_allocation.upgrade().is_none());
		let (activity, usage, _) = contents.stats();
		assert_eq!(activity.retired_allocations, 4);
		assert_eq!(usage.live_allocations, 0);
		assert_eq!(usage.queued_reclamations, 2);
	}

	const CACHED_VERSION: u64 = 9;

	async fn cached_artifacts(input: Input<u8>) -> Result<Output<Many<CachedArtifact>>, Infallible> {
		let value = input.into_inner();
		Ok(Output::new(Many::new(vec![
			CachedArtifact(value.wrapping_add(1)),
			CachedArtifact(value),
			CachedArtifact(value.wrapping_add(1)),
		])))
	}

	fn cached_compiler(storage: RecordingStorage, durable: bool) -> Compiler {
		let mut builder = Compiler::builder();
		builder.storage(storage);
		let registration = builder.resolver(cached_artifacts);
		if durable {
			registration.version(CACHED_VERSION);
		}
		block_on(builder.build()).expect("cached compiler should build")
	}

	fn counted_cached_compiler(storage: RecordingStorage, runs: Arc<AtomicUsize>) -> Compiler {
		let resolver = move |input: Input<u8>| {
			runs.fetch_add(1, Ordering::SeqCst);
			cached_artifacts(input)
		};
		let mut builder = Compiler::builder();
		builder.storage(storage);
		builder.resolver(resolver).version(CACHED_VERSION);
		block_on(builder.build()).expect("counted cached compiler should build")
	}

	fn cached_selector(input: u8) -> (InvocationId, ImplementationId) {
		let query = Query::<u8, Many<CachedArtifact>>::QUERY_ID;
		(
			InvocationId::of(query, input.value_id()),
			ImplementationId::version(query, CACHED_VERSION),
		)
	}

	#[test]
	fn durable_resolution_writes_canonical_artifacts_before_its_memo() {
		let storage = RecordingStorage::new();
		let compiler = cached_compiler(storage.clone(), true);
		let output = block_on(compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("durable query should resolve");

		let writes = storage.writes();
		let artifact_keys: Vec<RecordKey> = writes
			.iter()
			.filter_map(|write| match write {
				CacheWrite::Artifact(key) => Some(*key),
				CacheWrite::Memo => None,
			})
			.collect();
		assert_eq!(artifact_keys.len(), 2);
		assert_eq!(writes.len(), artifact_keys.len() + 1);
		assert_eq!(writes.last(), Some(&CacheWrite::Memo));
		assert!(
			artifact_keys.windows(2).all(|pair| pair[0] < pair[1]),
			"artifact records should be written once in canonical key order",
		);
		for key in &artifact_keys {
			assert!(block_on(storage.inner.load_record(*key))
				.expect("artifact cache should remain readable")
				.is_some(),);
		}

		let (invocation, implementation) = cached_selector(7);
		let memo_bytes = block_on(
			storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("memo cache should remain readable")
		.expect("complete durable resolution should store a memo candidate");
		let memo = decode_memo(&memo_bytes).expect("stored memo should be canonical");
		assert_eq!(memo.invocation, invocation);
		assert_eq!(memo.query, Query::<u8, Many<CachedArtifact>>::QUERY_ID);
		assert_eq!(memo.implementation, implementation);
		assert_eq!(memo.input, 7_u8.value_id());
		assert_eq!(memo.output_identity, output.value_id());
		assert!(memo.dependencies.is_empty());
		assert_eq!(memo.artifacts.len(), 3);
		let decoded = decode_output::<Many<CachedArtifact>>(memo.output_codec, &memo.output)
			.expect("stored output should decode")
			.expect("stored output codec should match");
		assert_eq!(decoded, output);
	}

	#[test]
	fn durable_candidate_rehydrates_without_rerunning_the_resolver() {
		let storage = RecordingStorage::new();
		let runs = Arc::new(AtomicUsize::new(0));
		let first = counted_cached_compiler(storage.clone(), runs.clone());
		let expected = block_on(first.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("first compiler should populate the durable cache");
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		let writes = storage.writes().len();

		let reopened = counted_cached_compiler(storage.clone(), runs.clone());
		let reused = block_on(reopened.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("reopened compiler should reuse the durable candidate");
		assert_eq!(reused, expected);
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		assert_eq!(storage.writes().len(), writes);
		assert_eq!(storage.memo_reads.load(Ordering::SeqCst), 2);

		let reads = storage.artifact_reads();
		assert_eq!(reads.len(), 2);
		assert!(
			reads.windows(2).all(|pair| pair[0] < pair[1]),
			"duplicate artifact contents should hydrate once in canonical key order",
		);
		let stats = reopened.stats();
		assert_eq!(stats.activity.resolution.requests, 1);
		assert_eq!(stats.activity.resolution.durable_attempts, 1);
		assert_eq!(stats.activity.resolution.durable_reuses, 1);
		assert_eq!(stats.activity.resolution.resolver_runs, 0);
		assert_eq!(stats.activity.durable.record_loads, 2);
		assert!(stats.activity.durable.record_bytes > 0);
		assert_eq!(stats.activity.content.allocations, 2);
		assert_eq!(stats.activity.content.interner_reuses, 1);
		assert_eq!(stats.content.indexed_keys, 2);
		assert_eq!(stats.content.live_allocations, 2);
		assert_cached_output_loads(&reopened, &reused);
	}

	#[test]
	fn persistence_ineligible_resolvers_perform_no_cache_work() {
		let ephemeral_storage = RecordingStorage::new();
		let ephemeral = cached_compiler(ephemeral_storage.clone(), false);
		block_on(ephemeral.invoke::<Query<u8, Many<CachedArtifact>>>(3))
			.expect("ephemeral durable output should still resolve");
		assert!(ephemeral_storage.writes().is_empty());
		assert_eq!(ephemeral_storage.memo_reads.load(Ordering::SeqCst), 0);
		assert!(ephemeral_storage.artifact_reads().is_empty());

		let transient_storage = RecordingStorage::new();
		let mut builder = Compiler::builder();
		builder.storage(transient_storage.clone());
		builder.resolver(source).version(CACHED_VERSION);
		let transient = block_on(builder.build()).expect("transient compiler should build");
		block_on(transient.invoke::<Query<u32, Source>>(3))
			.expect("durable resolver with transient output should resolve");
		assert!(transient_storage.writes().is_empty());
		assert_eq!(transient_storage.memo_reads.load(Ordering::SeqCst), 0);
		assert!(transient_storage.artifact_reads().is_empty());
	}

	fn assert_cached_output_loads(compiler: &Compiler, output: &Many<Entity<CachedArtifact>>) {
		let loaded = block_on(compiler.read(async || {
			let mut loaded = Vec::new();
			for entity in output.iter().copied() {
				loaded.push(load(entity).await?.0);
			}
			Ok::<_, ResolveError>(loaded)
		}))
		.expect("locally committed artifacts should remain loadable");
		assert_eq!(loaded, vec![8, 7, 8]);
	}

	fn populated_counted_cache() -> (RecordingStorage, Arc<AtomicUsize>) {
		let storage = RecordingStorage::new();
		let runs = Arc::new(AtomicUsize::new(0));
		let compiler = counted_cached_compiler(storage.clone(), runs.clone());
		block_on(compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("first compiler should populate the durable cache");
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		(storage, runs)
	}

	#[test]
	fn invalid_stale_and_incomplete_candidates_rerun_and_repair() {
		let (malformed_storage, malformed_runs) = populated_counted_cache();
		let (invocation, implementation) = cached_selector(7);
		block_on(malformed_storage.inner.store_memo_candidate(
			invocation,
			implementation,
			Arc::from(&b"not a memo"[..]),
		))
		.expect("test should replace the derived selector");
		let malformed = counted_cached_compiler(malformed_storage.clone(), malformed_runs.clone());
		let malformed_output = block_on(malformed.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("malformed candidate should fall back to resolution");
		assert_eq!(malformed_runs.load(Ordering::SeqCst), 2);
		assert_cached_output_loads(&malformed, &malformed_output);
		let repaired = block_on(
			malformed_storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("repaired memo should remain readable")
		.expect("successful rerun should replace the malformed candidate");
		decode_memo(&repaired).expect("successful rerun should store a canonical memo");

		let (stale_storage, stale_runs) = populated_counted_cache();
		let stale_bytes = block_on(
			stale_storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("memo should remain readable")
		.expect("first resolution should store a candidate");
		let mut stale = decode_memo(&stale_bytes).expect("stored memo should decode");
		stale.dependencies = Arc::from([DurableDependency::Service {
			service: ServiceId::new([91; 32]),
			key: ValueId::new([92; 32]),
			generation: DependencyGeneration::new(
				ObservationEpoch::new([93; 32]),
				RevisionSequence::new(1),
			),
		}]);
		let stale_bytes = encode_memo(&stale).expect("stale test memo should remain canonical");
		block_on(
			stale_storage
				.inner
				.store_memo_candidate(invocation, implementation, stale_bytes),
		)
		.expect("test should replace the derived selector");
		let stale_compiler = counted_cached_compiler(stale_storage.clone(), stale_runs.clone());
		let stale_output = block_on(stale_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("stale dependency should fall back to resolution");
		assert_eq!(stale_runs.load(Ordering::SeqCst), 2);
		assert_cached_output_loads(&stale_compiler, &stale_output);

		let (hole_storage, hole_runs) = populated_counted_cache();
		let hole_view = RecordingStorage {
			artifact_read_failure: Some(ArtifactReadFailure::Missing),
			..hole_storage.clone()
		};
		let hole_compiler = counted_cached_compiler(hole_view, hole_runs.clone());
		let hole_output = block_on(hole_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("artifact hole should fall back to resolution");
		assert_eq!(hole_runs.load(Ordering::SeqCst), 2);
		assert_cached_output_loads(&hole_compiler, &hole_output);
	}

	#[test]
	fn derived_cache_read_errors_do_not_gate_resolution() {
		let (memo_storage, memo_runs) = populated_counted_cache();
		let memo_error_view = RecordingStorage {
			fail_memo_read: true,
			..memo_storage.clone()
		};
		let memo_compiler = counted_cached_compiler(memo_error_view, memo_runs.clone());
		let memo_output = block_on(memo_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("memo adapter error should fall back to resolution");
		assert_eq!(memo_runs.load(Ordering::SeqCst), 2);
		assert_cached_output_loads(&memo_compiler, &memo_output);

		let (artifact_storage, artifact_runs) = populated_counted_cache();
		let artifact_error_view = RecordingStorage {
			artifact_read_failure: Some(ArtifactReadFailure::Error),
			..artifact_storage.clone()
		};
		let artifact_compiler = counted_cached_compiler(artifact_error_view, artifact_runs.clone());
		let artifact_output = block_on(artifact_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("artifact adapter error should fall back to resolution");
		assert_eq!(artifact_runs.load(Ordering::SeqCst), 2);
		assert_cached_output_loads(&artifact_compiler, &artifact_output);
	}

	#[test]
	fn derived_cache_failures_do_not_gate_local_resolution() {
		let conflict_storage = RecordingStorage::artifact_failure(ArtifactWriteFailure::Conflict(1));
		let conflict_compiler = cached_compiler(conflict_storage.clone(), true);
		let conflict_output = block_on(conflict_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("artifact cache conflict should not fail resolution");
		assert_cached_output_loads(&conflict_compiler, &conflict_output);
		let conflict_writes = conflict_storage.writes();
		assert_eq!(conflict_writes.len(), 2);
		assert!(conflict_writes
			.iter()
			.all(|write| matches!(write, CacheWrite::Artifact(_))),);
		let conflict_keys: Vec<RecordKey> = conflict_writes
			.iter()
			.map(|write| match write {
				CacheWrite::Artifact(key) => *key,
				CacheWrite::Memo => unreachable!("memo write was excluded above"),
			})
			.collect();
		assert!(
			block_on(conflict_storage.inner.load_record(conflict_keys[0]))
				.expect("partial cache should remain readable")
				.is_some(),
		);
		assert!(
			block_on(conflict_storage.inner.load_record(conflict_keys[1]))
				.expect("partial cache should remain readable")
				.is_none(),
		);
		let (invocation, implementation) = cached_selector(7);
		assert!(block_on(
			conflict_storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("memo cache should remain readable")
		.is_none(),);

		let error_storage = RecordingStorage::artifact_failure(ArtifactWriteFailure::Error(0));
		let error_compiler = cached_compiler(error_storage.clone(), true);
		let error_output = block_on(error_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("artifact adapter error should not fail resolution");
		assert_cached_output_loads(&error_compiler, &error_output);
		assert_eq!(error_storage.writes().len(), 1);
		assert!(block_on(
			error_storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("memo cache should remain readable")
		.is_none(),);

		let memo_storage = RecordingStorage::memo_failure();
		let memo_compiler = cached_compiler(memo_storage.clone(), true);
		let memo_output = block_on(memo_compiler.invoke::<Query<u8, Many<CachedArtifact>>>(7))
			.expect("memo adapter error should not fail resolution");
		assert_cached_output_loads(&memo_compiler, &memo_output);
		assert_eq!(memo_storage.writes().last(), Some(&CacheWrite::Memo));
		assert!(block_on(
			memo_storage
				.inner
				.load_memo_candidate(invocation, implementation),
		)
		.expect("memo cache should remain readable")
		.is_none(),);
	}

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

	async fn forward_source(input: Input<u64>) -> Result<Output<Source>, ResolveError> {
		let source = invoke::<Query<u32, Source>>(input.into_inner() as u32).await?;
		Ok(Output::forward(source))
	}

	fn pipeline_compiler() -> Compiler {
		let mut builder = Compiler::builder();
		builder.resolver(source);
		builder.resolver(parse);
		builder.resolver(summarize);
		block_on(builder.build()).expect("compiler should build")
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

	#[test]
	fn output_accessors_distinguish_produced_and_forwarded_values() {
		let produced = Output::new(7_u32);
		assert_eq!(produced.as_produced(), Some(&7));
		assert_eq!(produced.as_forwarded(), None);

		let forwarded = Output::<u32>::forward(11);
		assert_eq!(forwarded.as_produced(), None);
		assert_eq!(forwarded.as_forwarded(), Some(&11));
	}

	#[test]
	fn forwarding_preserves_the_nested_artifact_identity_and_producer() {
		let mut builder = Compiler::builder();
		builder.resolver(source);
		builder.resolver(forward_source);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let forwarded =
			block_on(compiler.invoke::<Query<u64, Source>>(7)).expect("forwarding query should resolve");
		let direct = block_on(compiler.invoke::<Query<u32, Source>>(7))
			.expect("producing query should remain independently resolvable");
		let loaded = block_on(compiler.read(async || load(forwarded).await))
			.expect("forwarded entity should remain loadable");

		assert_eq!(forwarded, direct);
		assert_eq!(loaded.0.as_ref(), "module 7");

		let producer = InvocationId::of(Query::<u32, Source>::QUERY_ID, 7_u32.value_id());
		let forwarding = InvocationId::of(Query::<u64, Source>::QUERY_ID, 7_u64.value_id());
		let memo = compiler
			.current_revision()
			.execution
			.memo(
				forwarding,
				Query::<u64, Source>::QUERY_ID,
				ResolverImplementation::Ephemeral,
			)
			.expect("memo store should remain available")
			.expect("successful forwarding query should have a memo");

		assert!(memo.resolution.artifacts.is_empty());
		assert!(memo.dependencies.iter().any(|dependency| {
			matches!(
				dependency,
				ResolutionDependency::Invocation { invocation, .. }
					if *invocation == producer
			)
		}));
		assert_eq!(
			compiler
				.inner
				.contents
				.producer(Source::SCHEMA_ID, forwarded.id())
				.expect("producer store should remain available"),
			Some(producer),
		);
	}

	async fn constant(_: Input<u32>) -> Result<Output<Source>, Infallible> {
		Ok(Output::new(Source(Arc::from("shared"))))
	}

	#[test]
	fn equal_content_is_shared_across_distinct_entities() {
		let mut builder = Compiler::builder();
		builder.resolver(constant);
		let compiler = block_on(builder.build()).expect("compiler should build");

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
		let compiler = block_on(builder.build()).expect("compiler should build");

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
		let compiler = block_on(builder.build()).expect("compiler should build");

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
		let compiler = block_on(Compiler::builder().build()).expect("compiler should build");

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
		let compiler = block_on(builder.build()).expect("compiler should build");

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
		let compiler = block_on(builder.build()).expect("compiler should build");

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

	#[derive(Clone, Default)]
	struct ResolutionGate {
		ready: Arc<AtomicBool>,
		waker: Arc<Mutex<Option<Waker>>>,
	}

	impl ResolutionGate {
		fn wait(&self) -> WaitForResolution {
			WaitForResolution(self.clone())
		}

		fn open(&self) {
			self.ready.store(true, Ordering::SeqCst);
			if let Some(waker) = self
				.waker
				.lock()
				.expect("resolution gate should remain available")
				.take()
			{
				waker.wake();
			}
		}
	}

	struct WaitForResolution(ResolutionGate);

	impl Future for WaitForResolution {
		type Output = ();

		fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
			if self.0.ready.load(Ordering::SeqCst) {
				Poll::Ready(())
			} else {
				*self
					.0
					.waker
					.lock()
					.expect("resolution gate should remain available") = Some(context.waker().clone());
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
		let compiler = block_on(builder.build()).expect("compiler should build");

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

	#[test]
	fn completed_successful_invocations_are_reused_by_exact_input_identity() {
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_runs = runs.clone();
		let resolver = move |input: Input<u32>| {
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				Ok::<_, Infallible>(Output::new(input.into_inner().to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let (first, repeated, other) = block_on(compiler.read(async || {
			let first = invoke::<Query<u32, String>>(7).await?;
			let repeated = invoke::<Query<u32, String>>(7).await?;
			let other = invoke::<Query<u32, String>>(8).await?;
			Ok::<_, ResolveError>((first, repeated, other))
		}))
		.expect("queries should resolve");

		assert_eq!(first, "7");
		assert_eq!(first, repeated);
		assert_eq!(other, "8");
		assert_eq!(runs.load(Ordering::SeqCst), 2);
		let stats = compiler.stats();
		assert_eq!(stats.activity.resolution.requests, 3);
		assert_eq!(stats.activity.resolution.local_reuses, 1);
		assert_eq!(stats.activity.resolution.resolver_runs, 2);
		assert_eq!(stats.activity.memo.admissions, 2);
		assert_eq!(stats.memo.retained_entries, 2);
		assert_eq!(stats.memo.live_layers, 1);
		assert_eq!(stats.recipes.invocations, 2);
		assert_eq!(stats.recipes.entity_producers, 0);
	}

	#[test]
	fn concurrent_identical_invocations_share_one_resolution() {
		let gate = ResolutionGate::default();
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_gate = gate.clone();
		let resolver_runs = runs.clone();
		let resolver = move |input: Input<u32>| {
			let resolver_gate = resolver_gate.clone();
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				resolver_gate.wait().await;
				Ok::<_, Infallible>(Output::new(input.into_inner().to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let (first, second) = block_on(compiler.read(async || {
			let mut first = Box::pin(invoke::<Query<u32, String>>(7));
			let mut second = Box::pin(invoke::<Query<u32, String>>(7));
			let waker = Waker::noop();
			let mut context = Context::from_waker(waker);
			assert!(first.as_mut().poll(&mut context).is_pending());
			assert!(second.as_mut().poll(&mut context).is_pending());
			assert_eq!(runs.load(Ordering::SeqCst), 1);

			gate.open();
			let Poll::Ready(first) = first.as_mut().poll(&mut context) else {
				panic!("the leader should complete after its resolver is released");
			};
			let Poll::Ready(second) = second.as_mut().poll(&mut context) else {
				panic!("the follower should observe the leader's result");
			};
			(first, second)
		}));

		assert_eq!(first.expect("leader should resolve"), "7");
		assert_eq!(second.expect("follower should resolve"), "7");
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		let resolution = compiler.stats().activity.resolution;
		assert_eq!(resolution.requests, 2);
		assert_eq!(resolution.coalesced_completions, 1);
		assert_eq!(resolution.resolver_runs, 1);
	}

	#[test]
	fn zero_memo_budget_still_coalesces_but_does_not_retain_successes() {
		let gate = ResolutionGate::default();
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_gate = gate.clone();
		let resolver_runs = runs.clone();
		let resolver = move |input: Input<u32>| {
			let resolver_gate = resolver_gate.clone();
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				resolver_gate.wait().await;
				Ok::<_, Infallible>(Output::new(input.into_inner().to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.memo_budget(0).resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let (first, second) = block_on(compiler.read(async || {
			let mut first = Box::pin(invoke::<Query<u32, String>>(7));
			let mut second = Box::pin(invoke::<Query<u32, String>>(7));
			let waker = Waker::noop();
			let mut context = Context::from_waker(waker);
			assert!(first.as_mut().poll(&mut context).is_pending());
			assert!(second.as_mut().poll(&mut context).is_pending());
			assert_eq!(runs.load(Ordering::SeqCst), 1);

			gate.open();
			let Poll::Ready(first) = first.as_mut().poll(&mut context) else {
				panic!("the leader should complete after its resolver is released");
			};
			let Poll::Ready(second) = second.as_mut().poll(&mut context) else {
				panic!("the follower should observe the leader's result");
			};
			(first, second)
		}));
		assert_eq!(first.expect("leader should resolve"), "7");
		assert_eq!(second.expect("follower should resolve"), "7");

		assert_eq!(
			block_on(compiler.invoke::<Query<u32, String>>(7)).expect("later pull should resolve"),
			"7",
		);
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn concurrent_failures_are_shared_but_the_next_request_retries() {
		let gate = ResolutionGate::default();
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_gate = gate.clone();
		let resolver_runs = runs.clone();
		let resolver = move |_: Input<u32>| {
			let resolver_gate = resolver_gate.clone();
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				resolver_gate.wait().await;
				Err::<Output<String>, _>(ResolverFailure)
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let (first, second) = block_on(compiler.read(async || {
			let mut first = Box::pin(invoke::<Query<u32, String>>(7));
			let mut second = Box::pin(invoke::<Query<u32, String>>(7));
			let waker = Waker::noop();
			let mut context = Context::from_waker(waker);
			assert!(first.as_mut().poll(&mut context).is_pending());
			assert!(second.as_mut().poll(&mut context).is_pending());
			assert_eq!(runs.load(Ordering::SeqCst), 1);

			gate.open();
			let Poll::Ready(first) = first.as_mut().poll(&mut context) else {
				panic!("the leader should return its resolver failure");
			};
			let Poll::Ready(second) = second.as_mut().poll(&mut context) else {
				panic!("the follower should observe the leader's failure");
			};
			(first, second)
		}));
		let first = first.expect_err("leader should fail");
		let second = second.expect_err("follower should fail");
		assert!(Arc::ptr_eq(&first.0, &second.0));
		assert!(first.is::<ResolverFailure>());
		assert!(second.is::<ResolverFailure>());

		let retry = block_on(compiler.invoke::<Query<u32, String>>(7))
			.expect_err("a completed failure must remain retryable");
		assert!(retry.is::<ResolverFailure>());
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn cancelling_the_leader_allows_a_follower_to_take_over() {
		let gate = ResolutionGate::default();
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_gate = gate.clone();
		let resolver_runs = runs.clone();
		let resolver = move |input: Input<u32>| {
			let resolver_gate = resolver_gate.clone();
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				resolver_gate.wait().await;
				Ok::<_, Infallible>(Output::new(input.into_inner().to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let output = block_on(compiler.read(async || {
			let mut leader = Box::pin(invoke::<Query<u32, String>>(7));
			let mut follower = Box::pin(invoke::<Query<u32, String>>(7));
			let waker = Waker::noop();
			let mut context = Context::from_waker(waker);
			assert!(leader.as_mut().poll(&mut context).is_pending());
			assert!(follower.as_mut().poll(&mut context).is_pending());
			assert_eq!(runs.load(Ordering::SeqCst), 1);

			drop(leader);
			assert!(follower.as_mut().poll(&mut context).is_pending());
			assert_eq!(runs.load(Ordering::SeqCst), 2);

			gate.open();
			let Poll::Ready(output) = follower.as_mut().poll(&mut context) else {
				panic!("the replacement leader should complete");
			};
			output
		}))
		.expect("replacement leader should resolve");

		assert_eq!(output, "7");
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn failed_invocations_are_not_memoized_and_retry() {
		let runs = Arc::new(AtomicUsize::new(0));
		let resolver_runs = runs.clone();
		let resolver = move |_: Input<u32>| {
			let resolver_runs = resolver_runs.clone();
			async move {
				resolver_runs.fetch_add(1, Ordering::SeqCst);
				Err::<Output<String>, _>(ResolverFailure)
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(resolver);
		let compiler = block_on(builder.build()).expect("compiler should build");

		for _ in 0..2 {
			let error = block_on(compiler.invoke::<Query<u32, String>>(7))
				.expect_err("resolver should fail on every attempt");
			assert!(error.is::<ResolverFailure>());
		}

		let invocation = InvocationId::of(Query::<u32, String>::QUERY_ID, 7_u32.value_id());
		assert!(compiler
			.current_revision()
			.execution
			.memo(
				invocation,
				Query::<u32, String>::QUERY_ID,
				ResolverImplementation::Ephemeral,
			)
			.expect("memo store should remain available")
			.is_none());
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn parent_memo_captures_deduplicated_child_and_entity_observations() {
		let child_runs = Arc::new(AtomicUsize::new(0));
		let child_resolver_runs = child_runs.clone();
		let child = move |input: Input<u32>| {
			let child_resolver_runs = child_resolver_runs.clone();
			async move {
				child_resolver_runs.fetch_add(1, Ordering::SeqCst);
				Ok::<_, Infallible>(Output::new(Source(
					format!("module {}", input.into_inner()).into(),
				)))
			}
		};
		let parent_runs = Arc::new(AtomicUsize::new(0));
		let parent_resolver_runs = parent_runs.clone();
		let parent = move |input: Input<u64>| {
			let parent_resolver_runs = parent_resolver_runs.clone();
			async move {
				parent_resolver_runs.fetch_add(1, Ordering::SeqCst);
				let source = invoke::<Query<u32, Source>>(input.into_inner() as u32).await?;
				let loaded = load(source).await?;
				Ok::<_, ResolveError>(Output::new(loaded.0.to_string()))
			}
		};
		let mut builder = Compiler::builder();
		builder.resolver(child);
		builder.resolver(parent);
		let compiler = block_on(builder.build()).expect("compiler should build");

		let first =
			block_on(compiler.invoke::<Query<u64, String>>(7)).expect("pipeline should resolve");
		let repeated = block_on(compiler.invoke::<Query<u64, String>>(7))
			.expect("completed parent memo should resolve");
		let child_again = block_on(compiler.invoke::<Query<u32, Source>>(7))
			.expect("completed child memo should resolve independently");
		let child_value = block_on(compiler.read(async || load(child_again).await))
			.expect("memoized child artifact should remain loadable");
		assert_eq!(first, "module 7");
		assert_eq!(first, repeated);
		assert_eq!(child_value.0.as_ref(), "module 7");
		assert_eq!(child_runs.load(Ordering::SeqCst), 1);
		assert_eq!(parent_runs.load(Ordering::SeqCst), 1);

		let child_invocation = InvocationId::of(Query::<u32, Source>::QUERY_ID, 7_u32.value_id());
		let child_entity = EntityId::output(child_invocation, &[]);
		let child_content = ContentId::of_bytes(b"module 7");
		let parent_invocation = InvocationId::of(Query::<u64, String>::QUERY_ID, 7_u64.value_id());
		let memo = compiler
			.current_revision()
			.execution
			.memo(
				parent_invocation,
				Query::<u64, String>::QUERY_ID,
				ResolverImplementation::Ephemeral,
			)
			.expect("memo store should remain available")
			.expect("successful parent should have a memo");

		assert_eq!(
			&*memo.dependencies,
			&[
				ResolutionDependency::Entity(EntityObservation {
					schema: Source::SCHEMA_ID,
					entity: child_entity,
					content: child_content,
				}),
				ResolutionDependency::Invocation {
					invocation: child_invocation,
					output: Entity::<Source>::new(child_entity).value_id(),
				},
			],
		);
	}
}
