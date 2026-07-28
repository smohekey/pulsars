//! Language-neutral incremental compiler infrastructure.
//!
//! This first implementation slice defines stable value and query shapes, typed
//! resolvers and services, and the immutable compiler shell assembled by
//! [`CompilerBuilder`]. Query execution, revision publication, mutation, and
//! persistence are introduced by later slices.

mod compiler;
mod identity;
mod query;
mod service;
mod value;

pub use self::{
	compiler::{
		BuildError, Compiler, CompilerBuilder, ResolverImplementation, ResolverRegistration,
		WeakCompiler,
	},
	identity::{ContentId, EntityId, ImplementationId, QueryId, SchemaId, ShapeId, ValueId},
	query::{Input, Output, Query, QueryShape, Resolver},
	service::Service,
	value::{
		Artifact, Entity, InputValue, Many, OutputValue, PersistableArtifact, Set, ValueIdentity,
	},
};
