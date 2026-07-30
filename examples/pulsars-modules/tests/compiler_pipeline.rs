use std::{
	collections::BTreeSet,
	future::Future,
	pin::pin,
	task::{Context, Poll, Waker},
};

use pulsars_compiler::{load, Compiler, EntityId, Query, Set};
use pulsars_modules::compiler::{
	configure_compiler, BuildRequest, Executable, HirModule, LoweredOutput, ModuleGraph, ModuleId,
	ObjectCode, ParsedModule, ParsedOutput, Source, WorkspaceConfig,
};

fn block_on<F: Future>(future: F) -> F::Output {
	let mut future = pin!(future);
	let waker = Waker::noop();
	let mut context = Context::from_waker(waker);
	loop {
		match future.as_mut().poll(&mut context) {
			Poll::Ready(value) => return value,
			Poll::Pending => std::thread::yield_now(),
		}
	}
}

fn compiler() -> Compiler {
	let workspace = WorkspaceConfig::default()
		.with_module(ModuleId::new("values"), "let answer = 41;")
		.with_module(
			ModuleId::new("math"),
			"import values;\nlet double = values.answer + values.answer;",
		)
		.with_module(
			ModuleId::new("app"),
			"import math;\nimport values;\nlet result = math.double(values.answer + 1);",
		)
		.with_module(
			ModuleId::new("tools"),
			"import values;\nlet result = values.answer + 1;",
		);
	let mut builder = Compiler::builder();
	configure_compiler(&mut builder, workspace);
	block_on(builder.build()).expect("modules compiler should build")
}

fn module_names(graph: &ModuleGraph) -> BTreeSet<&str> {
	graph
		.modules()
		.iter()
		.map(ModuleId::as_str)
		.collect::<BTreeSet<_>>()
}

fn object_ids(objects: &Set<pulsars_compiler::Entity<ObjectCode>>) -> BTreeSet<EntityId> {
	objects.iter().map(|entity| entity.id()).collect()
}

#[test]
fn registers_each_static_pipeline_edge_by_its_complete_shape() {
	let compiler = compiler();

	assert!(compiler.has_resolver::<Query<ModuleId, Source>>());
	assert!(compiler.has_resolver::<Query<Source, ParsedOutput>>());
	assert!(compiler.has_resolver::<Query<ParsedModule, LoweredOutput>>());
	assert!(compiler.has_resolver::<Query<BuildRequest, ModuleGraph>>());
	assert!(compiler.has_resolver::<Query<HirModule, ObjectCode>>());
	assert!(compiler.has_resolver::<Query<ModuleGraph, Set<ObjectCode>>>());
	assert!(compiler.has_resolver::<Query<Set<ObjectCode>, Executable>>());
	assert!(compiler.has_resolver::<Query<BuildRequest, Executable>>());
}

#[test]
fn caller_roots_split_over_imports_and_reconverge_at_linking() {
	let compiler = compiler();
	let app = BuildRequest::new(ModuleId::new("app"));
	let app_graph_entity =
		block_on(compiler.invoke::<Query<BuildRequest, ModuleGraph>>(app.clone())).unwrap();
	let app_graph = block_on(compiler.read(async || load(app_graph_entity).await)).unwrap();
	assert_eq!(
		module_names(&app_graph),
		BTreeSet::from(["app", "math", "values"])
	);
	assert_eq!(
		app_graph.imports(),
		[
			(ModuleId::new("app"), ModuleId::new("math")),
			(ModuleId::new("app"), ModuleId::new("values")),
			(ModuleId::new("math"), ModuleId::new("values")),
		]
	);

	let app_objects =
		block_on(compiler.invoke::<Query<ModuleGraph, Set<ObjectCode>>>(app_graph_entity)).unwrap();
	let linked =
		block_on(compiler.invoke::<Query<Set<ObjectCode>, Executable>>(app_objects.clone())).unwrap();
	let app_executable = block_on(compiler.invoke::<Query<BuildRequest, Executable>>(app)).unwrap();
	assert_eq!(app_executable, linked);

	let tools = BuildRequest::new(ModuleId::new("tools"));
	let tools_graph_entity =
		block_on(compiler.invoke::<Query<BuildRequest, ModuleGraph>>(tools.clone())).unwrap();
	let tools_graph = block_on(compiler.read(async || load(tools_graph_entity).await)).unwrap();
	assert_eq!(
		module_names(&tools_graph),
		BTreeSet::from(["tools", "values"])
	);
	let tools_objects =
		block_on(compiler.invoke::<Query<ModuleGraph, Set<ObjectCode>>>(tools_graph_entity)).unwrap();

	let app_object_ids = object_ids(&app_objects);
	let tools_object_ids = object_ids(&tools_objects);
	let shared = app_object_ids
		.intersection(&tools_object_ids)
		.copied()
		.collect::<Vec<_>>();
	assert_eq!(
		shared.len(),
		1,
		"the values module branch should merge across roots"
	);

	let tools_executable =
		block_on(compiler.invoke::<Query<BuildRequest, Executable>>(tools)).unwrap();
	let (app_bytes, tools_bytes) = block_on(compiler.read(async || {
		Ok::<_, pulsars_compiler::ResolveError>((
			load(app_executable).await?.bytes().to_vec(),
			load(tools_executable).await?.bytes().to_vec(),
		))
	}))
	.unwrap();
	assert!(!app_bytes.is_empty());
	assert!(!tools_bytes.is_empty());
	assert_ne!(app_bytes, tools_bytes);
}
