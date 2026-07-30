use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use pulsars_compiler::{
	invoke, Artifact, ArtifactOutput, Compiler, ContentId, Entity, Input, InputValue, Output,
	OutputMaterializer, OutputValue, Query, ResolveError, SchemaId, ShapeId, Transient, ValueId,
	ValueIdentity,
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

macro_rules! artifact {
	($name:ident, $schema:literal) => {
		#[derive(Clone, Debug, Eq, PartialEq)]
		struct $name(Arc<str>);

		impl ValueIdentity for $name {
			fn value_id(&self) -> ValueId {
				ValueId::artifact(Self::SCHEMA_ID, self.content_id())
			}
		}

		impl Artifact for $name {
			type Persistence = Transient;

			const SCHEMA_ID: SchemaId = SchemaId::new([$schema; 32]);

			fn content_id(&self) -> ContentId {
				ContentId::of_bytes(self.0.as_bytes())
			}
		}

		impl InputValue for $name {
			const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
			type Resolved = Entity<Self>;
		}

		impl OutputValue for $name {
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

artifact!(Leaf, 81);
artifact!(Root, 82);

#[test]
fn real_threads_coalesce_shared_children_and_intern_equal_content() {
	const THREADS: usize = 16;
	const LEAVES: usize = 4;

	let barrier = Arc::new(Barrier::new(THREADS));
	let leaf_runs = Arc::new(AtomicUsize::new(0));
	let root_runs = Arc::new(AtomicUsize::new(0));

	let leaf = {
		let leaf_runs = leaf_runs.clone();
		move |_input: Input<u8>| {
			let leaf_runs = leaf_runs.clone();
			async move {
				leaf_runs.fetch_add(1, Ordering::SeqCst);
				std::thread::sleep(Duration::from_millis(20));
				Ok::<_, Infallible>(Output::new(Leaf(Arc::from("shared leaf"))))
			}
		}
	};
	let root = {
		let barrier = barrier.clone();
		let root_runs = root_runs.clone();
		move |input: Input<u32>| {
			let barrier = barrier.clone();
			let root_runs = root_runs.clone();
			async move {
				root_runs.fetch_add(1, Ordering::SeqCst);
				let input = input.into_inner();
				barrier.wait();
				invoke::<Query<u8, Leaf>>((input as usize % LEAVES) as u8).await?;
				Ok::<_, ResolveError>(Output::new(Root(Arc::from("shared root"))))
			}
		}
	};

	let mut builder = Compiler::builder();
	builder.resolver(leaf);
	builder.resolver(root);
	let compiler = block_on(builder.build()).expect("concurrent test compiler should build");

	std::thread::scope(|scope| {
		let handles: Vec<_> = (0..THREADS)
			.map(|input| {
				let compiler = compiler.clone();
				scope.spawn(move || {
					block_on(compiler.invoke::<Query<u32, Root>>(input as u32))
						.expect("concurrent resolution should succeed")
				})
			})
			.collect();
		for handle in handles {
			handle.join().expect("resolution thread should not panic");
		}
	});

	assert_eq!(root_runs.load(Ordering::SeqCst), THREADS);
	assert_eq!(leaf_runs.load(Ordering::SeqCst), LEAVES);
	let stats = compiler.stats();
	assert_eq!(
		stats.activity.resolution.resolver_runs,
		(THREADS + LEAVES) as u64,
	);
	assert_eq!(
		stats.activity.resolution.coalesced_completions,
		(THREADS - LEAVES) as u64,
	);
	assert_eq!(stats.activity.content.allocations, 2);
	assert_eq!(
		stats.activity.content.interner_reuses,
		(THREADS + LEAVES - 2) as u64,
	);
}
