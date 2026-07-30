//! Language-owned integration with the generic incremental compiler.

mod artifact;
mod resolver;
mod workspace;

pub use self::{
	artifact::{
		BuildRequest, Executable, HirModule, HirOrigins, LoweringDiagnostics, ModuleGraph, ModuleId,
		ObjectCode, ParseDiagnostics, ParsedModule, Source, SourceLocations,
	},
	resolver::{configure_compiler, LoweredOutput, ParsedOutput},
	workspace::{Workspace, WorkspaceConfig, WorkspaceDecodeError, WorkspaceState, WorkspaceUpdate},
};
