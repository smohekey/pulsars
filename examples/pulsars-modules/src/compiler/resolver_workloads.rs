use std::{
	convert::Infallible,
	future::Future,
	pin::pin,
	sync::{
		atomic::{AtomicUsize, Ordering},
		Arc,
	},
	task::{Context, Poll, Waker},
};

use pulsars_compiler::{
	load, Compiler, CompilerActivity, CompilerBuilder, Entity, MemoryStorage, Query, ResolveError,
	Set,
};

use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct PhaseRuns {
	source: usize,
	parse: usize,
	lower: usize,
	module_graph: usize,
	codegen: usize,
	object_set: usize,
	link: usize,
	executable: usize,
}

impl PhaseRuns {
	fn since(self, earlier: Self) -> Self {
		Self {
			source: self.source.saturating_sub(earlier.source),
			parse: self.parse.saturating_sub(earlier.parse),
			lower: self.lower.saturating_sub(earlier.lower),
			module_graph: self.module_graph.saturating_sub(earlier.module_graph),
			codegen: self.codegen.saturating_sub(earlier.codegen),
			object_set: self.object_set.saturating_sub(earlier.object_set),
			link: self.link.saturating_sub(earlier.link),
			executable: self.executable.saturating_sub(earlier.executable),
		}
	}

	fn total(self) -> u64 {
		[
			self.source,
			self.parse,
			self.lower,
			self.module_graph,
			self.codegen,
			self.object_set,
			self.link,
			self.executable,
		]
		.into_iter()
		.sum::<usize>() as u64
	}
}

#[derive(Default)]
struct PhaseCounters {
	source: AtomicUsize,
	parse: AtomicUsize,
	lower: AtomicUsize,
	module_graph: AtomicUsize,
	codegen: AtomicUsize,
	object_set: AtomicUsize,
	link: AtomicUsize,
	executable: AtomicUsize,
}

impl PhaseCounters {
	fn snapshot(&self) -> PhaseRuns {
		PhaseRuns {
			source: self.source.load(Ordering::SeqCst),
			parse: self.parse.load(Ordering::SeqCst),
			lower: self.lower.load(Ordering::SeqCst),
			module_graph: self.module_graph.load(Ordering::SeqCst),
			codegen: self.codegen.load(Ordering::SeqCst),
			object_set: self.object_set.load(Ordering::SeqCst),
			link: self.link.load(Ordering::SeqCst),
			executable: self.executable.load(Ordering::SeqCst),
		}
	}
}

#[derive(Clone, Copy, Debug)]
struct Measurement {
	phases: PhaseRuns,
	activity: CompilerActivity,
}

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

fn workspace() -> WorkspaceConfig {
	WorkspaceConfig::default()
		.with_module(ModuleId::new("values"), "let answer = 41;")
		.with_module(
			ModuleId::new("math"),
			"import values;\nlet double = values.answer + values.answer;",
		)
		.with_module(
			ModuleId::new("app"),
			"import math;\nimport values;\nlet result = math.double(values.answer + 1);",
		)
}

fn configure_counted(
	builder: &mut CompilerBuilder,
	workspace: WorkspaceConfig,
	counters: &Arc<PhaseCounters>,
) {
	builder.service::<Workspace>(Some(workspace));

	let runs = counters.clone();
	builder.resolver(move |input: Input<ModuleId>| {
		runs.source.fetch_add(1, Ordering::SeqCst);
		source(input)
	});

	let runs = counters.clone();
	builder.resolver(move |input: Input<Source>| {
		runs.parse.fetch_add(1, Ordering::SeqCst);
		parse(input)
	});

	let runs = counters.clone();
	builder.resolver(move |input: Input<ParsedModule>| {
		runs.lower.fetch_add(1, Ordering::SeqCst);
		lower(input)
	});

	let runs = counters.clone();
	builder.resolver(move |input: Input<BuildRequest>| {
		runs.module_graph.fetch_add(1, Ordering::SeqCst);
		module_graph(input)
	});

	let runs = counters.clone();
	builder
		.resolver(move |input: Input<HirModule>| {
			runs.codegen.fetch_add(1, Ordering::SeqCst);
			codegen(input)
		})
		.fingerprint(*hir::HIR_SCHEMA.as_bytes());

	let runs = counters.clone();
	builder.resolver(move |input: Input<ModuleGraph>| {
		runs.object_set.fetch_add(1, Ordering::SeqCst);
		object_set(input)
	});

	let runs = counters.clone();
	builder
		.resolver(move |input: Input<Set<ObjectCode>>| {
			runs.link.fetch_add(1, Ordering::SeqCst);
			link(input)
		})
		.version(1);

	let runs = counters.clone();
	builder
		.resolver(move |input: Input<BuildRequest>| {
			runs.executable.fetch_add(1, Ordering::SeqCst);
			executable(input)
		})
		.version(1);
}

fn compiler(
	storage: MemoryStorage,
	workspace: WorkspaceConfig,
	counters: &Arc<PhaseCounters>,
) -> Compiler {
	let mut builder = Compiler::builder();
	builder.storage(storage);
	configure_counted(&mut builder, workspace, counters);
	block_on(builder.build()).expect("modules compiler should build")
}

fn measure<T>(
	compiler: &Compiler,
	counters: &PhaseCounters,
	action: impl FnOnce() -> T,
) -> (T, Measurement) {
	let before_stats = compiler.stats();
	let before_phases = counters.snapshot();
	let output = action();
	let measurement = Measurement {
		phases: counters.snapshot().since(before_phases),
		activity: compiler.stats().since(&before_stats),
	};
	assert_eq!(
		measurement.activity.resolution.resolver_runs,
		measurement.phases.total(),
		"framework and example-local resolver counts must describe the same work",
	);
	(output, measurement)
}

fn compile(compiler: &Compiler) -> Entity<Executable> {
	block_on(
		compiler.invoke::<Query<BuildRequest, Executable>>(BuildRequest::new(ModuleId::new("app"))),
	)
	.expect("app should compile")
}

fn executable_bytes(compiler: &Compiler, executable: Entity<Executable>) -> Vec<u8> {
	block_on(compiler.read(async || Ok::<_, ResolveError>(load(executable).await?.bytes().to_vec())))
		.expect("executable should remain loadable")
}

fn set_source(compiler: &Compiler, module: &str, text: &'static str) -> bool {
	block_on(compiler.mutate(|mutation| {
		mutation.update::<Workspace, _, _, _>(|workspace| {
			Ok::<_, Infallible>(workspace.set(ModuleId::new(module), text))
		})
	}))
	.expect("workspace edit should publish")
}

fn hir_for(compiler: &Compiler, module: &str) -> Entity<HirModule> {
	let source = block_on(compiler.invoke::<Query<ModuleId, Source>>(ModuleId::new(module)))
		.expect("source should resolve");
	let (parsed, _, _) =
		block_on(compiler.invoke::<Query<Source, ParsedOutput>>(source)).expect("source should parse");
	let (hir, _, _) = block_on(compiler.invoke::<Query<ParsedModule, LoweredOutput>>(parsed))
		.expect("module should lower");
	hir
}

#[test]
fn incremental_workload_exercises_semantic_cutoff_and_graph_reshaping() {
	let counters = Arc::new(PhaseCounters::default());
	let compiler = compiler(MemoryStorage::new(), workspace(), &counters);

	let (cold_executable, cold) = measure(&compiler, &counters, || compile(&compiler));
	let cold_bytes = executable_bytes(&compiler, cold_executable);
	assert_eq!(
		cold.phases,
		PhaseRuns {
			source: 3,
			parse: 3,
			lower: 3,
			module_graph: 1,
			codegen: 3,
			object_set: 1,
			link: 1,
			executable: 1,
		},
	);

	let (identical_executable, identical) = measure(&compiler, &counters, || compile(&compiler));
	assert_eq!(identical_executable, cold_executable);
	assert_eq!(identical.phases, PhaseRuns::default());
	assert_eq!(identical.activity.resolution.requests, 1);
	assert_eq!(identical.activity.resolution.local_reuses, 1);

	assert!(set_source(
		&compiler,
		"values",
		"let   answer = 41; // trivia only"
	));
	let (trivia_executable, trivia) = measure(&compiler, &counters, || compile(&compiler));
	assert_eq!(executable_bytes(&compiler, trivia_executable), cold_bytes);
	assert_eq!(
		trivia.phases,
		PhaseRuns {
			source: 1,
			parse: 1,
			lower: 1,
			module_graph: 1,
			object_set: 1,
			..PhaseRuns::default()
		},
	);

	assert!(set_source(&compiler, "values", "let answer = 42;"));
	let (semantic_executable, semantic) = measure(&compiler, &counters, || compile(&compiler));
	let semantic_bytes = executable_bytes(&compiler, semantic_executable);
	assert_ne!(semantic_bytes, cold_bytes);
	assert_eq!(
		semantic.phases,
		PhaseRuns {
			source: 1,
			parse: 1,
			lower: 1,
			module_graph: 1,
			codegen: 1,
			object_set: 1,
			link: 1,
			executable: 1,
		},
	);

	assert!(set_source(
		&compiler,
		"app",
		"let result = math.double(values.answer + 1);"
	));
	let (reshaped_executable, reshaped) = measure(&compiler, &counters, || compile(&compiler));
	assert_ne!(
		executable_bytes(&compiler, reshaped_executable),
		semantic_bytes
	);
	assert_eq!(
		reshaped.phases,
		PhaseRuns {
			source: 1,
			parse: 1,
			lower: 1,
			module_graph: 1,
			codegen: 1,
			object_set: 1,
			link: 1,
			executable: 1,
		},
	);
}

#[test]
fn warm_restart_reconstructs_transient_frontend_and_reuses_durable_backend() {
	let storage = MemoryStorage::new();
	let first_counters = Arc::new(PhaseCounters::default());
	let first = compiler(storage.clone(), workspace(), &first_counters);
	let expected = executable_bytes(&first, compile(&first));
	drop(first);

	let reopened_counters = Arc::new(PhaseCounters::default());
	let reopened = compiler(storage, WorkspaceConfig::default(), &reopened_counters);
	let (executable, warm) = measure(&reopened, &reopened_counters, || compile(&reopened));

	assert_eq!(executable_bytes(&reopened, executable), expected);
	assert_eq!(
		warm.phases,
		PhaseRuns {
			source: 3,
			parse: 3,
			lower: 3,
			module_graph: 1,
			object_set: 1,
			executable: 1,
			..PhaseRuns::default()
		},
	);
	assert!(warm.activity.resolution.durable_attempts > 0);
	assert!(warm.activity.resolution.durable_reuses > 0);
	assert!(warm.activity.durable.record_loads > 0);
}

#[test]
fn equal_module_values_keep_distinct_entities_while_sharing_content() {
	let workspace = WorkspaceConfig::default()
		.with_module(ModuleId::new("left"), "let value = 1;")
		.with_module(ModuleId::new("right"), "let value = 1;");
	let counters = Arc::new(PhaseCounters::default());
	let compiler = compiler(MemoryStorage::new(), workspace, &counters);

	let left_hir = hir_for(&compiler, "left");
	let right_hir = hir_for(&compiler, "right");
	assert_ne!(left_hir.id(), right_hir.id());

	let left = block_on(compiler.invoke::<Query<HirModule, ObjectCode>>(left_hir))
		.expect("left module should generate object code");
	let before = compiler.stats();
	let right = block_on(compiler.invoke::<Query<HirModule, ObjectCode>>(right_hir))
		.expect("right module should generate object code");
	let activity = compiler.stats().since(&before);
	let (left_bytes, right_bytes) = block_on(compiler.read(async || {
		Ok::<_, ResolveError>((
			load(left).await?.bytes().to_vec(),
			load(right).await?.bytes().to_vec(),
		))
	}))
	.expect("equal object code should remain loadable");

	assert_ne!(left.id(), right.id());
	assert_eq!(left_bytes, right_bytes);
	assert_eq!(activity.resolution.resolver_runs, 1);
	assert_eq!(activity.content.allocations, 0);
	assert_eq!(activity.content.interner_reuses, 1);
}
