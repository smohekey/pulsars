//! Language-owned integration with the generic incremental compiler.

mod artifact;
mod workspace;

pub use self::{
	artifact::{
		HirModule, HirOrigins, LoweringDiagnostics, ModuleId, ParseDiagnostics, ParsedModule, Source,
		SourceLocations,
	},
	workspace::{Workspace, WorkspaceConfig, WorkspaceDecodeError, WorkspaceState, WorkspaceUpdate},
};
