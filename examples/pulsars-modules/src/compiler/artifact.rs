use std::sync::Arc;

use pulsars_compiler::{
	Artifact, ArtifactOutput, CodecId, ContentId, DependencyKey, Entity, InputValue,
	OutputMaterializer, OutputValue, PersistableValue, ResolveError, SchemaId, ShapeId, Transient,
	ValueId, ValueIdentity,
};
use pulsars_syntax::Syntax;

use crate::{hir, syntax};

macro_rules! artifact_value {
	($type:ty) => {
		impl ValueIdentity for $type {
			fn value_id(&self) -> ValueId {
				ValueId::artifact(Self::SCHEMA_ID, self.content_id())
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

/// Stable language-defined name of one module.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ModuleId(Arc<str>);

impl ModuleId {
	/// Constructs a module identity.
	#[must_use]
	pub fn new(name: impl Into<Arc<str>>) -> Self {
		Self(name.into())
	}

	/// Returns the canonical module name.
	#[must_use]
	pub fn as_str(&self) -> &str {
		&self.0
	}
}

impl ValueIdentity for ModuleId {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(b"pulsars/examples/modules/module-id/v1", self.0.as_bytes())
	}
}

impl InputValue for ModuleId {
	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/examples/modules/shape/module-id/v1");
	type Resolved = Self;
}

impl PersistableValue for ModuleId {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/examples/modules/module-id", 1);

	type DecodeError = std::string::FromUtf8Error;

	fn encode(&self) -> Vec<u8> {
		self.0.as_bytes().to_vec()
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		String::from_utf8(bytes.to_vec()).map(Self::new)
	}
}

impl DependencyKey for ModuleId {}

#[derive(Debug)]
struct SourceInner {
	module: ModuleId,
	text: Arc<str>,
}

/// Immutable source snapshot read from the revisioned workspace.
#[derive(Clone, Debug)]
pub struct Source(Arc<SourceInner>);

impl Source {
	/// Constructs one immutable module source.
	#[must_use]
	pub fn new(module: ModuleId, text: impl Into<Arc<str>>) -> Self {
		Self(Arc::new(SourceInner {
			module,
			text: text.into(),
		}))
	}

	/// Returns the module whose source this is.
	#[must_use]
	pub fn module(&self) -> &ModuleId {
		&self.0.module
	}

	/// Returns the complete source text.
	#[must_use]
	pub fn text(&self) -> &str {
		&self.0.text
	}
}

impl Artifact for Source {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared("pulsars/examples/modules/source", 1, [0; 32]);

	fn content_id(&self) -> ContentId {
		content_id(
			b"source/v1",
			[self.module().as_str().as_bytes(), self.text().as_bytes()],
		)
	}
}

artifact_value!(Source);

/// Immutable generated syntax snapshot for one parsed module.
#[derive(Clone, Debug)]
pub struct ParsedModule(Syntax<syntax::Modules>);

impl ParsedModule {
	/// Constructs a parsed artifact from its immutable green root.
	#[must_use]
	pub const fn new(syntax: Syntax<syntax::Modules>) -> Self {
		Self(syntax)
	}

	/// Returns the immutable generated syntax root.
	#[must_use]
	pub const fn syntax(&self) -> &Syntax<syntax::Modules> {
		&self.0
	}

	/// Reconstructs a fresh generated AST editor over this immutable snapshot.
	#[must_use]
	pub fn ast(&self) -> syntax::ast::Module {
		syntax::ast::from_syntax(self.0.clone())
			.expect("ParsedModule always contains the generated module root")
	}
}

impl Artifact for ParsedModule {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/parsed-module",
		1,
		*syntax::SYNTAX_SCHEMA_FINGERPRINT.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(self.0.content_id().as_bytes())
	}
}

artifact_value!(ParsedModule);

/// Current logical syntax-anchor ranges for one module source.
#[derive(Clone, Debug)]
pub struct SourceLocations(pulsars_syntax::SourceLocations<ModuleId>);

impl SourceLocations {
	/// Wraps a generated source-location snapshot.
	#[must_use]
	pub const fn new(locations: pulsars_syntax::SourceLocations<ModuleId>) -> Self {
		Self(locations)
	}

	/// Returns the generated location snapshot.
	#[must_use]
	pub const fn locations(&self) -> &pulsars_syntax::SourceLocations<ModuleId> {
		&self.0
	}
}

impl Artifact for SourceLocations {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/source-locations",
		1,
		*syntax::SYNTAX_SCHEMA_FINGERPRINT.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		let source = self.0.source().value_id();
		let ranges = self.0.ranges_content_id();
		content_id(
			b"source-locations/v1",
			[source.as_bytes().as_slice(), ranges.as_bytes().as_slice()],
		)
	}
}

artifact_value!(SourceLocations);

/// Resilient parser diagnostics emitted for one source snapshot.
#[derive(Clone, Debug)]
pub struct ParseDiagnostics(Arc<[pulsars_syntax::Diagnostic]>);

impl ParseDiagnostics {
	/// Constructs an immutable parser-diagnostic artifact.
	#[must_use]
	pub fn new(diagnostics: impl Into<Arc<[pulsars_syntax::Diagnostic]>>) -> Self {
		Self(diagnostics.into())
	}

	/// Returns the ordered parser diagnostics.
	#[must_use]
	pub fn entries(&self) -> &[pulsars_syntax::Diagnostic] {
		&self.0
	}
}

impl Artifact for ParseDiagnostics {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/parse-diagnostics",
		1,
		*syntax::SYNTAX_SCHEMA_FINGERPRINT.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(pulsars_syntax::diagnostics_content_id(&self.0).as_bytes())
	}
}

artifact_value!(ParseDiagnostics);

/// Generated semantic HIR for one module.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirModule(hir::HirRoot);

impl HirModule {
	/// Wraps a generated HIR root.
	#[must_use]
	pub const fn new(value: hir::HirRoot) -> Self {
		Self(value)
	}

	/// Returns the generated HIR value.
	#[must_use]
	pub const fn value(&self) -> &hir::HirRoot {
		&self.0
	}
}

impl Artifact for HirModule {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/hir-module",
		1,
		*hir::HIR_SCHEMA.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(self.0.content_id().as_bytes())
	}
}

artifact_value!(HirModule);

/// Generated HIR occurrence origins retained separately from semantic values.
#[derive(Clone, Debug)]
pub struct HirOrigins(pulsars_hir::Origins);

impl HirOrigins {
	/// Wraps generated lowering origins.
	#[must_use]
	pub const fn new(origins: pulsars_hir::Origins) -> Self {
		Self(origins)
	}

	/// Returns the generated origins.
	#[must_use]
	pub const fn origins(&self) -> &pulsars_hir::Origins {
		&self.0
	}
}

impl Artifact for HirOrigins {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/hir-origins",
		1,
		*hir::HIR_SCHEMA.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(self.0.content_id().as_bytes())
	}
}

artifact_value!(HirOrigins);

/// Recovered structural lowering diagnostics retained beside semantic HIR.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoweringDiagnostics(pulsars_hir::Diagnostics);

impl LoweringDiagnostics {
	/// Wraps generated lowering diagnostics.
	#[must_use]
	pub const fn new(diagnostics: pulsars_hir::Diagnostics) -> Self {
		Self(diagnostics)
	}

	/// Returns the generated lowering diagnostics.
	#[must_use]
	pub const fn diagnostics(&self) -> &pulsars_hir::Diagnostics {
		&self.0
	}
}

impl Artifact for LoweringDiagnostics {
	type Persistence = Transient;

	const SCHEMA_ID: SchemaId = SchemaId::declared(
		"pulsars/examples/modules/lowering-diagnostics",
		1,
		*hir::HIR_SCHEMA.as_bytes(),
	);

	fn content_id(&self) -> ContentId {
		ContentId::of_bytes(self.0.content_id().as_bytes())
	}
}

artifact_value!(LoweringDiagnostics);

fn content_id<'a>(domain: &[u8], parts: impl IntoIterator<Item = &'a [u8]>) -> ContentId {
	let parts = parts.into_iter().collect::<Vec<_>>();
	let mut encoded = Vec::new();
	encoded.extend_from_slice(&(domain.len() as u64).to_le_bytes());
	encoded.extend_from_slice(domain);
	encoded.extend_from_slice(&(parts.len() as u64).to_le_bytes());
	for part in parts {
		encoded.extend_from_slice(&(part.len() as u64).to_le_bytes());
		encoded.extend_from_slice(part);
	}
	ContentId::of_bytes(&encoded)
}
