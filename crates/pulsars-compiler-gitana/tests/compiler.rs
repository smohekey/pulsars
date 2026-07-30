use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use gitana_file_store_memory::MemoryFileStore;
use gitana_object::Sha256;
use gitana_object_store::ObjectStore;
use gitana_repository::Repository;
use pulsars_compiler::{
	load, observe, Artifact, ArtifactOutput, CodecId, Compiler, ContentId, DependencyKey, Durable,
	Entity, Input, InputValue, MutableService, Observations, Output, OutputMaterializer, OutputValue,
	PersistableValue, Query, RefreshOutcome, ResolveError, SchemaId, Service, ServiceAccessError,
	ServiceId, ShapeId, Transient, ValueDecodeError, ValueId, ValueIdentity, WeakCompiler,
};
use pulsars_compiler_gitana::GitanaStorage;

type TestStorage = GitanaStorage<MemoryFileStore, Sha256>;

async fn storage(namespace: &str) -> TestStorage {
	let repository = Repository::new(ObjectStore::new(MemoryFileStore::new()));
	repository.init().await.expect("initialize repository");
	GitanaStorage::new(repository, namespace).expect("valid namespace")
}

struct Editor;

impl Service for Editor {
	const SERVICE_ID: ServiceId = ServiceId::new([0x91; 32]);

	type Config = String;
	type State = String;
	type Error = Infallible;

	fn create(
		config: Self::Config,
		_compiler: WeakCompiler,
	) -> Result<(Self, Self::State), Self::Error> {
		Ok((Self, config))
	}
}

struct EditorUpdate<'a> {
	state: &'a mut String,
	observations: Observations<'a, Editor>,
}

impl EditorUpdate<'_> {
	fn set(&mut self, text: &str) {
		text.clone_into(self.state);
		self.observations.reset();
	}
}

impl MutableService for Editor {
	type Update<'a> = EditorUpdate<'a>;

	fn update<'a>(
		&'a self,
		state: &'a mut Self::State,
		observations: Observations<'a, Self>,
	) -> Self::Update<'a> {
		EditorUpdate {
			state,
			observations,
		}
	}
}

#[derive(Clone)]
struct DocumentKey(u8);

impl ValueIdentity for DocumentKey {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(b"pulsars/compiler-gitana/test/document/v1", &[self.0])
	}
}

impl DependencyKey for DocumentKey {}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Source(Arc<str>);

impl ValueIdentity for Source {
	fn value_id(&self) -> ValueId {
		ValueId::artifact(Self::SCHEMA_ID, self.content_id())
	}
}

impl Artifact for Source {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::new([0x92; 32]);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(self.0.as_bytes())
	}
}

impl InputValue for Source {
	const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
	type Resolved = Entity<Self>;
}

impl OutputValue for Source {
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

async fn source(input: Input<u8>) -> Result<Output<Source>, ServiceAccessError> {
	let key = DocumentKey(input.into_inner());
	let text = observe::<Editor, _, _, _>(key, |_, state| Arc::<str>::from(state.as_str()))?;
	Ok(Output::new(Source(text)))
}

async fn editor_compiler(storage: TestStorage, initial: &str) -> Compiler {
	let mut builder = Compiler::builder();
	builder
		.storage(storage)
		.service::<Editor>(Some(initial.to_owned()));
	builder.resolver(source);
	builder.build().await.expect("build compiler")
}

async fn source_text(compiler: &Compiler) -> Arc<str> {
	let source = compiler
		.invoke::<Query<u8, Source>>(1)
		.await
		.expect("resolve source");
	compiler
		.read(async || load(source).await)
		.await
		.expect("load source")
		.0
}

async fn set_text(compiler: &Compiler, text: &str) {
	let text = text.to_owned();
	compiler
		.mutate(|mutation| {
			mutation
				.update::<Editor, _, _, _>(|editor| {
					editor.set(&text);
					Ok::<_, Infallible>(())
				})
				.expect("stage editor update");
			Ok::<_, Infallible>(())
		})
		.await
		.expect("publish editor update");
}

#[tokio::test]
async fn compiler_reopens_persisted_service_state() {
	let storage = storage("compiler-reopen").await;
	let first = editor_compiler(storage.clone(), "initial").await;
	set_text(&first, "persisted").await;
	let revision = first.revision_id();
	drop(first);

	let reopened = editor_compiler(storage, "discarded").await;
	assert_eq!(reopened.revision_id(), revision);
	assert_eq!(source_text(&reopened).await.as_ref(), "persisted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_initial_compilers_adopt_one_complete_history() {
	let storage = storage("compiler-initial-race").await;
	let (first, second) = tokio::join!(
		editor_compiler(storage.clone(), "first"),
		editor_compiler(storage, "second"),
	);
	assert_eq!(first.revision_id(), second.revision_id());
	let first_text = source_text(&first).await;
	let second_text = source_text(&second).await;
	assert_eq!(first_text, second_text);
	assert!(first_text.as_ref() == "first" || first_text.as_ref() == "second");
}

#[tokio::test]
async fn refresh_adopts_a_revision_published_by_another_compiler() {
	let storage = storage("compiler-refresh").await;
	let external = editor_compiler(storage.clone(), "initial").await;
	let local = editor_compiler(storage, "discarded").await;
	let previous = local.revision_id();
	assert_eq!(source_text(&local).await.as_ref(), "initial");

	set_text(&external, "external").await;
	let current = external.revision_id();
	assert_ne!(current, previous);
	assert_eq!(source_text(&local).await.as_ref(), "initial");
	assert_eq!(
		local.refresh().await.expect("refresh"),
		RefreshOutcome::Updated { previous, current }
	);
	assert_eq!(source_text(&local).await.as_ref(), "external");
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CachedArtifact(u8);

impl ValueIdentity for CachedArtifact {
	fn value_id(&self) -> ValueId {
		ValueId::artifact(Self::SCHEMA_ID, self.content_id())
	}
}

impl Artifact for CachedArtifact {
	type Persistence = Durable;

	const SCHEMA_ID: SchemaId = SchemaId::new([0x93; 32]);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(&[self.0])
	}
}

impl PersistableValue for CachedArtifact {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler-gitana/test/cached-artifact", 1);

	type DecodeError = ValueDecodeError;

	fn encode(&self) -> Vec<u8> {
		vec![self.0]
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		match bytes {
			[value] => Ok(Self(*value)),
			_ => Err(ValueDecodeError::InvalidLength {
				value: "cached artifact",
				expected: 1,
				actual: bytes.len(),
			}),
		}
	}
}

impl InputValue for CachedArtifact {
	const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
	type Resolved = Entity<Self>;
}

impl OutputValue for CachedArtifact {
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

async fn cached_compiler(storage: TestStorage, runs: Arc<AtomicUsize>) -> Compiler {
	let resolver = move |input: Input<u8>| {
		runs.fetch_add(1, Ordering::SeqCst);
		async move {
			Ok::<_, Infallible>(Output::new(CachedArtifact(
				input.into_inner().wrapping_add(1),
			)))
		}
	};
	let mut builder = Compiler::builder();
	builder.storage(storage);
	builder.resolver(resolver).version(7);
	builder.build().await.expect("build cached compiler")
}

async fn cached_value(compiler: &Compiler, input: u8) -> u8 {
	let artifact = compiler
		.invoke::<Query<u8, CachedArtifact>>(input)
		.await
		.expect("resolve cached artifact");
	compiler
		.read(async || load(artifact).await)
		.await
		.expect("load cached artifact")
		.0
}

#[tokio::test]
async fn reopened_compiler_reuses_a_durable_resolver_candidate() {
	let storage = storage("compiler-cache").await;
	let runs = Arc::new(AtomicUsize::new(0));
	let first = cached_compiler(storage.clone(), runs.clone()).await;
	assert_eq!(cached_value(&first, 7).await, 8);
	assert_eq!(runs.load(Ordering::SeqCst), 1);
	drop(first);

	let reopened = cached_compiler(storage, runs.clone()).await;
	assert_eq!(cached_value(&reopened, 7).await, 8);
	assert_eq!(runs.load(Ordering::SeqCst), 1);
}
