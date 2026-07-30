//! Language-neutral incremental compiler infrastructure.
//!
//! The current implementation defines stable value and query shapes, typed
//! resolvers and services, immutable compiler construction, structured
//! in-memory query invocation, successful resolution memo reuse, immutable
//! semantic revisions, atomic service-backed mutation, lazy cross-revision
//! validation, semantic output cutoff, service-owned update facades, and
//! observation-continuity reset. Resolvers may forward already-resolved
//! outputs, allowing caller-defined roots to compose splitting pipelines
//! without rematerializing their final artifacts. A backend-neutral storage
//! contract, in-memory adapter, typed artifact payload codecs, canonical output
//! codecs, semantic-record validation, and a canonical revision-manifest codec
//! support storage-aware compiler construction: a build creates or reopens one
//! scoped history and hydrates registered service state before becoming
//! available. Mutations use a runtime-neutral asynchronous writer gate while
//! preserving synchronous callbacks and serialized base selection. Successful
//! mutations persist and compare-and-swap publish complete revisions, with
//! mandatory preflight synchronization and conflict refresh. Explicit
//! writer-gated refresh lets applications choose their read-side freshness
//! policy without adding storage I/O to ordinary reads. Durably identified
//! resolvers with completely persistable output shapes write canonical
//! artifact records and memo candidates after atomic local commit; this
//! derived-cache path is best effort and cannot fail successful resolution.
//! Eligible pulls load and strictly validate those candidates, recursively
//! decode their typed output, hydrate distinct artifact records once, and
//! atomically admit the complete result. Any cache absence, incompatibility,
//! corruption, stale dependency, or adapter failure reruns the resolver.
//! Concurrent pulls of one invocation in the same pinned revision coalesce
//! behind one cancellation-safe leader without holding synchronization guards
//! across asynchronous work. Completed memos from every live revision layer
//! share one compiler-wide weighted LRU with a configurable estimated-byte
//! budget; active values remain alive independently through their `Arc`
//! ownership. Revision-local bindings own immutable artifact allocations
//! shared through a weak content-addressed interner; expired interner metadata
//! is reclaimed by later local commits without a background task.
//!
//! Stable invocation recipes and entity-to-producer associations are retained
//! for the lifetime of a compiler. This preserves the guarantee that a cheap
//! [`Entity`] handle copied from an older revision can pull its producer in a
//! later revision. [`Compiler::stats`] exposes that intentionally monotonic
//! retention through [`RecipeUsage`]; dropping the compiler is its reclamation
//! boundary.

mod compiler;
mod execution;
mod identity;
mod in_flight;
mod memo_cache;
mod memo_persistence;
mod mutation;
mod output_persistence;
mod query;
mod records;
mod revision;
mod service;
mod stats;
mod storage;
mod value;
mod writer_gate;

pub use self::{
	compiler::{
		BuildError, Compiler, CompilerBuilder, HistoryCompatibilityError, HistoryError, RefreshOutcome,
		ResolverImplementation, ResolverRegistration, WeakCompiler,
	},
	execution::{invoke, load, observe, EngineError, OutputMaterializer, ResolveError},
	identity::{
		CodecId, ContentId, DependencyGeneration, EntityId, ImplementationId, InvocationId,
		ObservationEpoch, QueryId, RevisionId, RevisionSequence, SchemaId, ServiceId, ShapeId, ValueId,
	},
	mutation::{MutateError, Mutation, PublishError, ServiceUpdateError},
	output_persistence::{ArtifactOutput, CompositeOutput, InlineOutput, OutputPersistence},
	query::{Input, Output, Query, QueryShape, Resolver},
	service::{DependencyKey, MutableService, Observations, Service, ServiceAccessError},
	stats::{
		CompilerActivity, CompilerStats, ContentActivity, ContentUsage, DurableActivity, MemoActivity,
		MemoUsage, RecipeUsage, ResolutionActivity,
	},
	storage::{
		EncodedRecord, MemoryStorage, MemoryStorageError, PublishOutcome, RecordKey, Storage,
		StorageCorruption, StorageError, StoreOutcome,
	},
	value::{
		Artifact, ArtifactPersistence, Durable, Entity, InputValue, Many, OutputValue,
		PersistableArtifact, PersistableValue, Set, Transient, ValueDecodeError, ValueIdentity,
	},
};
