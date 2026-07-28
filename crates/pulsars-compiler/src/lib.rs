//! Language-neutral incremental compiler infrastructure.
//!
//! The current implementation defines stable value and query shapes, typed
//! resolvers and services, immutable compiler construction, structured
//! in-memory query invocation, and successful resolution memo reuse. Revision
//! publication, mutation, invalidation, and persistence are introduced by later
//! slices.

mod compiler;
mod execution;
mod identity;
mod query;
mod service;
mod value;

pub use self::{
	compiler::{
		BuildError, Compiler, CompilerBuilder, ResolverImplementation, ResolverRegistration,
		WeakCompiler,
	},
	execution::{invoke, load, EngineError, OutputMaterializer, ResolveError},
	identity::{
		ContentId, EntityId, ImplementationId, InvocationId, QueryId, SchemaId, ShapeId, ValueId,
	},
	query::{Input, Output, Query, QueryShape, Resolver},
	service::Service,
	value::{
		Artifact, Entity, InputValue, Many, OutputValue, PersistableArtifact, Set, ValueIdentity,
	},
};
