use std::{
	collections::{BTreeSet, VecDeque},
	error::Error,
	fmt,
};

use pulsars_compiler::{
	invoke, load, CompilerBuilder, Entity, Input, Output, Query, ResolveError, ServiceAccessError,
	Set,
};

use crate::hir;

use super::{
	BuildRequest, Executable, HirModule, HirOrigins, LoweringDiagnostics, ModuleGraph, ModuleId,
	ObjectCode, ParseDiagnostics, ParsedModule, Source, SourceLocations, Workspace, WorkspaceConfig,
};

/// Complete output shape of the generated parser boundary.
pub type ParsedOutput = (ParsedModule, SourceLocations, ParseDiagnostics);

/// Complete output shape of the generated lowering boundary.
pub type LoweredOutput = (HirModule, HirOrigins, LoweringDiagnostics);

/// Registers the modules language's workspace and complete static query pipeline.
pub fn configure_compiler(builder: &mut CompilerBuilder, workspace: WorkspaceConfig) {
	builder.service::<Workspace>(Some(workspace));
	builder.resolver(source);
	builder.resolver(parse);
	builder.resolver(lower);
	builder.resolver(module_graph);
	builder
		.resolver(codegen)
		.fingerprint(*hir::HIR_SCHEMA.as_bytes());
	builder.resolver(object_set);
	builder.resolver(link).version(1);
	builder.resolver(executable).version(1);
}

#[derive(Debug)]
enum SourceError {
	Workspace(ServiceAccessError),
	UnknownModule(ModuleId),
}

impl fmt::Display for SourceError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Workspace(_) => formatter.write_str("could not read the modules workspace"),
			Self::UnknownModule(module) => {
				write!(formatter, "unknown module `{}`", module.as_str())
			}
		}
	}
}

impl Error for SourceError {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		match self {
			Self::Workspace(source) => Some(source),
			Self::UnknownModule(_) => None,
		}
	}
}

async fn source(input: Input<ModuleId>) -> Result<Output<Source>, SourceError> {
	let module = input.into_inner();
	let text = Workspace::read_source(module.clone())
		.map_err(SourceError::Workspace)?
		.ok_or_else(|| SourceError::UnknownModule(module.clone()))?;
	Ok(Output::new(Source::new(module, text)))
}

async fn parse(input: Input<Source>) -> Result<Output<ParsedOutput>, ResolveError> {
	let source = load(input.into_inner()).await?;
	let (root, diagnostics) = crate::syntax::ast::parse_with_diagnostics(source.text());
	let locations = crate::syntax::ast::source_locations(&root, source.module().clone());
	let syntax = pulsars_syntax::AstNode::syntax(&root)
		.expect("a freshly parsed module root must remain current");

	Ok(Output::new((
		ParsedModule::new(syntax),
		SourceLocations::new(locations),
		ParseDiagnostics::new(diagnostics),
	)))
}

async fn lower(input: Input<ParsedModule>) -> Result<Output<LoweredOutput>, ResolveError> {
	let parsed = load(input.into_inner()).await?;
	let ast = parsed.ast();
	let (lowered, diagnostics) = hir::lower(&ast);
	let (value, origins) = lowered.into_parts();

	Ok(Output::new((
		HirModule::new(value),
		HirOrigins::new(origins),
		LoweringDiagnostics::new(diagnostics),
	)))
}

async fn parsed_module(module: ModuleId) -> Result<Entity<ParsedModule>, ResolveError> {
	let source = invoke::<Query<ModuleId, Source>>(module).await?;
	let (parsed, _, _) = invoke::<Query<Source, ParsedOutput>>(source).await?;
	Ok(parsed)
}

async fn hir_module(module: ModuleId) -> Result<Entity<HirModule>, ResolveError> {
	let parsed = parsed_module(module).await?;
	let (hir, _, _) = invoke::<Query<ParsedModule, LoweredOutput>>(parsed).await?;
	Ok(hir)
}

async fn module_graph(input: Input<BuildRequest>) -> Result<Output<ModuleGraph>, ResolveError> {
	let entry = input.into_inner().entry().clone();
	let mut pending = VecDeque::from([entry.clone()]);
	let mut modules = BTreeSet::new();
	let mut imports = BTreeSet::new();

	while let Some(module) = pending.pop_front() {
		if !modules.insert(module.clone()) {
			continue;
		}

		let parsed = load(parsed_module(module.clone()).await?).await?;
		let ast = parsed.ast();
		for import in ast.imports() {
			let Some(imported) = import.path().and_then(|path| path.value()) else {
				continue;
			};
			let imported = ModuleId::new(imported);
			imports.insert((module.clone(), imported.clone()));
			if !modules.contains(&imported) {
				pending.push_back(imported);
			}
		}
	}

	Ok(Output::new(ModuleGraph::new(entry, modules, imports)))
}

async fn codegen(input: Input<HirModule>) -> Result<Output<ObjectCode>, ResolveError> {
	let hir = load(input.into_inner()).await?;
	Ok(Output::new(ObjectCode::new(
		*hir.value().content_id().as_bytes(),
	)))
}

async fn object_set(input: Input<ModuleGraph>) -> Result<Output<Set<ObjectCode>>, ResolveError> {
	let graph = load(input.into_inner()).await?;
	let mut objects = Vec::with_capacity(graph.modules().len());

	for module in graph.modules().iter().cloned() {
		let hir = hir_module(module).await?;
		objects.push(invoke::<Query<HirModule, ObjectCode>>(hir).await?);
	}

	Ok(Output::forward(Set::new(objects)))
}

async fn link(input: Input<Set<ObjectCode>>) -> Result<Output<Executable>, ResolveError> {
	let mut objects = Vec::new();
	for object in input.into_inner().iter().copied() {
		objects.push(load(object).await?.bytes().to_vec());
	}
	objects.sort();

	let mut executable = Vec::new();
	executable.extend_from_slice(&(objects.len() as u64).to_le_bytes());
	for object in objects {
		executable.extend_from_slice(&(object.len() as u64).to_le_bytes());
		executable.extend_from_slice(&object);
	}
	Ok(Output::new(Executable::new(executable)))
}

async fn executable(input: Input<BuildRequest>) -> Result<Output<Executable>, ResolveError> {
	let request = input.into_inner();
	let graph = invoke::<Query<BuildRequest, ModuleGraph>>(request).await?;
	let objects = invoke::<Query<ModuleGraph, Set<ObjectCode>>>(graph).await?;
	let executable = invoke::<Query<Set<ObjectCode>, Executable>>(objects).await?;
	Ok(Output::forward(executable))
}

#[cfg(test)]
#[path = "resolver_workloads.rs"]
mod workload_tests;
