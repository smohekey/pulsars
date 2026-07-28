//! Language-neutral incremental compiler infrastructure.
//!
//! The current implementation defines stable value and query shapes, typed
//! resolvers and services, immutable compiler construction, structured
//! in-memory query invocation, successful resolution memo reuse, immutable
//! semantic revisions, atomic service-backed mutation, lazy cross-revision
//! validation, and semantic output cutoff. Durable storage is introduced by a
//! later slice.

mod compiler;
mod execution;
mod identity;
mod mutation;
mod query;
mod revision;
mod service;
mod value;

pub use self::{
	compiler::{
		BuildError, Compiler, CompilerBuilder, ResolverImplementation, ResolverRegistration,
		WeakCompiler,
	},
	execution::{invoke, load, observe, EngineError, OutputMaterializer, ResolveError},
	identity::{
		ContentId, DependencyGeneration, EntityId, ImplementationId, InvocationId, ObservationEpoch,
		QueryId, RevisionId, RevisionSequence, SchemaId, ServiceId, ShapeId, ValueId,
	},
	mutation::{MutateError, Mutation, PublishError, ServiceUpdate, ServiceUpdateError},
	query::{Input, Output, Query, QueryShape, Resolver},
	service::{DependencyKey, Service, ServiceAccessError},
	value::{
		Artifact, Entity, InputValue, Many, OutputValue, PersistableArtifact, PersistableValue, Set,
		ValueDecodeError, ValueIdentity,
	},
};
