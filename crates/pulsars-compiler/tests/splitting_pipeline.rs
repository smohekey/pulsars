//! Public-API example of a fixed query pipeline whose invocation set varies
//! with the modules discovered from a caller-supplied root.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use pulsars_compiler::{
	invoke, load, Artifact, ArtifactOutput, Compiler, ContentId, Entity, EntityId, Input, InputValue,
	Output, OutputMaterializer, OutputValue, Query, QueryShape, ResolveError, SchemaId, Set, ShapeId,
	Transient, ValueId, ValueIdentity,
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
struct BuildRequest {
	entry: Arc<str>,
}

impl BuildRequest {
	fn new(entry: &str) -> Self {
		Self {
			entry: Arc::from(entry),
		}
	}
}

impl ValueIdentity for BuildRequest {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(
			b"pulsars/compiler/example/build-request/v1",
			self.entry.as_bytes(),
		)
	}
}

impl InputValue for BuildRequest {
	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/example/shape/build-request/v1");
	type Resolved = Self;
}

// This local macro stands in for the planned artifact derive. None of these
// example-domain types are part of the compiler framework itself.
macro_rules! text_artifact {
	($type:ident, $schema:expr) => {
		#[derive(Clone, Debug, Eq, PartialEq)]
		struct $type(Arc<str>);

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

text_artifact!(Source, 31);
text_artifact!(Ast, 32);
text_artifact!(Hir, 33);
text_artifact!(ObjectCode, 34);
text_artifact!(Executable, 35);

#[derive(Clone, Debug, Eq, PartialEq)]
struct ModuleGraph {
	modules: Set<String>,
}

impl ValueIdentity for ModuleGraph {
	fn value_id(&self) -> ValueId {
		ValueId::artifact(Self::SCHEMA_ID, self.content_id())
	}
}

impl Artifact for ModuleGraph {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::new([36; 32]);

	fn content_id(&self) -> ContentId {
		let mut encoded = Vec::new();
		for module in self.modules.iter() {
			encoded.extend_from_slice(&(module.len() as u64).to_le_bytes());
			encoded.extend_from_slice(module.as_bytes());
		}
		ContentId::of_bytes(&encoded)
	}
}

impl InputValue for ModuleGraph {
	const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
	type Resolved = Entity<Self>;
}

impl OutputValue for ModuleGraph {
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

#[derive(Debug)]
struct UnknownModule(String);

impl fmt::Display for UnknownModule {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(formatter, "unknown example module `{}`", self.0)
	}
}

impl Error for UnknownModule {}

async fn source(input: Input<String>) -> Result<Output<Source>, UnknownModule> {
	let module = input.into_inner();
	let text = match module.as_str() {
		"core" => "core:",
		"app" => "app:core",
		"tools" => "tools:app",
		_ => return Err(UnknownModule(module)),
	};
	Ok(Output::new(Source(Arc::from(text))))
}

async fn parse(input: Input<Source>) -> Result<Output<Ast>, ResolveError> {
	let source = load(input.into_inner()).await?;
	Ok(Output::new(Ast(source.0)))
}

fn split_module(ast: &str) -> (&str, impl Iterator<Item = &str>) {
	let (module, imports) = ast.split_once(':').unwrap_or((ast, ""));
	(
		module,
		imports.split(',').filter(|import| !import.is_empty()),
	)
}

async fn module_graph(input: Input<BuildRequest>) -> Result<Output<ModuleGraph>, ResolveError> {
	let mut pending = vec![input.into_inner().entry.to_string()];
	let mut modules = BTreeSet::new();

	while let Some(module) = pending.pop() {
		if !modules.insert(module.clone()) {
			continue;
		}
		let source = invoke::<Query<String, Source>>(module).await?;
		let ast = invoke::<Query<Source, Ast>>(source).await?;
		let ast = load(ast).await?;
		let (_, imports) = split_module(&ast.0);
		pending.extend(imports.map(str::to_owned));
	}

	Ok(Output::new(ModuleGraph {
		modules: Set::new(modules.into_iter().collect::<Vec<_>>()),
	}))
}

async fn lower(input: Input<Ast>) -> Result<Output<Hir>, ResolveError> {
	let ast = load(input.into_inner()).await?;
	let (module, _) = split_module(&ast.0);
	Ok(Output::new(Hir(Arc::from(module))))
}

async fn codegen(input: Input<Hir>) -> Result<Output<ObjectCode>, ResolveError> {
	let hir = load(input.into_inner()).await?;
	Ok(Output::new(ObjectCode(Arc::from(format!(
		"object({})",
		hir.0
	)))))
}

async fn object_set(input: Input<ModuleGraph>) -> Result<Output<Set<ObjectCode>>, ResolveError> {
	let graph = load(input.into_inner()).await?;
	let mut objects = Vec::with_capacity(graph.modules.len());

	for module in graph.modules.iter().cloned() {
		let source = invoke::<Query<String, Source>>(module).await?;
		let ast = invoke::<Query<Source, Ast>>(source).await?;
		let hir = invoke::<Query<Ast, Hir>>(ast).await?;
		objects.push(invoke::<Query<Hir, ObjectCode>>(hir).await?);
	}

	// This resolver assembled the resolved set from the selected branch
	// invocations, so their existing object identities must be forwarded.
	Ok(Output::forward(Set::new(objects)))
}

async fn link(input: Input<Set<ObjectCode>>) -> Result<Output<Executable>, ResolveError> {
	let mut objects = Vec::new();
	for object in input.into_inner().iter().copied() {
		objects.push(load(object).await?.0.to_string());
	}
	objects.sort();
	Ok(Output::new(Executable(Arc::from(format!(
		"executable[{}]",
		objects.join(",")
	)))))
}

async fn executable(input: Input<BuildRequest>) -> Result<Output<Executable>, ResolveError> {
	let graph = invoke::<Query<BuildRequest, ModuleGraph>>(input.into_inner()).await?;
	let objects = invoke::<Query<ModuleGraph, Set<ObjectCode>>>(graph).await?;
	let executable = invoke::<Query<Set<ObjectCode>, Executable>>(objects).await?;
	// The link query, rather than this convenience root, owns the executable.
	Ok(Output::forward(executable))
}

fn compiler(codegen_runs: Arc<AtomicUsize>) -> Compiler {
	let counted_codegen = move |input: Input<Hir>| {
		let codegen_runs = codegen_runs.clone();
		async move {
			codegen_runs.fetch_add(1, Ordering::SeqCst);
			codegen(input).await
		}
	};

	let mut builder = Compiler::builder();
	builder.resolver(source);
	builder.resolver(parse);
	builder.resolver(module_graph);
	builder.resolver(lower);
	builder.resolver(counted_codegen);
	builder.resolver(object_set);
	builder.resolver(link);
	builder.resolver(executable);
	block_on(builder.build()).expect("example compiler should build")
}

fn load_object_entities(
	compiler: &Compiler,
	objects: &Set<Entity<ObjectCode>>,
) -> BTreeMap<String, EntityId> {
	block_on(compiler.read(async || {
		let mut loaded = BTreeMap::new();
		for entity in objects.iter().copied() {
			loaded.insert(load(entity).await?.0.to_string(), entity.id());
		}
		Ok::<_, ResolveError>(loaded)
	}))
	.expect("object code should remain loadable")
}

#[test]
fn caller_defined_root_splits_and_reconverges_the_static_pipeline() {
	let codegen_runs = Arc::new(AtomicUsize::new(0));
	let compiler = compiler(codegen_runs.clone());

	let app_request = BuildRequest::new("app");
	let app_executable =
		block_on(compiler.invoke::<Query<BuildRequest, Executable>>(app_request.clone()))
			.expect("app should compile");
	let app_graph = block_on(compiler.invoke::<Query<BuildRequest, ModuleGraph>>(app_request))
		.expect("app graph should resolve");
	let app_objects = block_on(compiler.invoke::<Query<ModuleGraph, Set<ObjectCode>>>(app_graph))
		.expect("app objects should resolve");

	let tools_request = BuildRequest::new("tools");
	let tools_executable =
		block_on(compiler.invoke::<Query<BuildRequest, Executable>>(tools_request.clone()))
			.expect("tools should compile");
	let tools_graph = block_on(compiler.invoke::<Query<BuildRequest, ModuleGraph>>(tools_request))
		.expect("tools graph should resolve");
	let tools_objects = block_on(compiler.invoke::<Query<ModuleGraph, Set<ObjectCode>>>(tools_graph))
		.expect("tools objects should resolve");

	assert_eq!(app_objects.len(), 2);
	assert_eq!(tools_objects.len(), 3);
	assert_eq!(codegen_runs.load(Ordering::SeqCst), 3);

	let app_entities = load_object_entities(&compiler, &app_objects);
	let tools_entities = load_object_entities(&compiler, &tools_objects);
	assert_eq!(
		app_entities.get("object(core)"),
		tools_entities.get("object(core)")
	);
	assert_eq!(
		app_entities.get("object(app)"),
		tools_entities.get("object(app)")
	);
	assert!(tools_entities.contains_key("object(tools)"));

	let directly_linked =
		block_on(compiler.invoke::<Query<Set<ObjectCode>, Executable>>(tools_objects))
			.expect("tools objects should link");
	assert_eq!(tools_executable, directly_linked);

	let (app, tools) = block_on(compiler.read(async || {
		Ok::<_, ResolveError>((load(app_executable).await?, load(tools_executable).await?))
	}))
	.expect("executables should remain loadable");
	assert_eq!(app.0.as_ref(), "executable[object(app),object(core)]");
	assert_eq!(
		tools.0.as_ref(),
		"executable[object(app),object(core),object(tools)]"
	);
}

#[test]
fn each_static_pipeline_edge_has_its_own_query_shape() {
	let queries = [
		Query::<BuildRequest, ModuleGraph>::QUERY_ID,
		Query::<String, Source>::QUERY_ID,
		Query::<Source, Ast>::QUERY_ID,
		Query::<Ast, Hir>::QUERY_ID,
		Query::<Hir, ObjectCode>::QUERY_ID,
		Query::<ModuleGraph, Set<ObjectCode>>::QUERY_ID,
		Query::<Set<ObjectCode>, Executable>::QUERY_ID,
		Query::<BuildRequest, Executable>::QUERY_ID,
	];
	let query_count = queries.len();

	assert_eq!(
		queries.into_iter().collect::<BTreeSet<_>>().len(),
		query_count,
	);
}
