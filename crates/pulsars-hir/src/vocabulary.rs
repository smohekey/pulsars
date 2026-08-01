use pulsars_syntax::SyntaxRoleId;

use crate::{HirFieldId, HirTargetId, SchemaFingerprint};
use pulsars_syntax::SyntaxSchemaFingerprint;

/// An already-resolved indefinite article for a generated diagnostic noun.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Article {
	/// The article `a`.
	A,
	/// The article `an`.
	An,
	/// No article.
	None,
}

impl Article {
	/// The article text, excluding any following space.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::A => "a",
			Self::An => "an",
			Self::None => "",
		}
	}
}

/// One language-defined noun used by diagnostic presentation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Noun {
	/// Language-defined display name.
	pub name: &'static str,
	/// Article selected or inferred by the lowering plan.
	pub article: Article,
}

impl Noun {
	/// Constructs one generated noun.
	#[must_use]
	pub const fn new(name: &'static str, article: Article) -> Self {
		Self { name, article }
	}

	/// Formats this noun with its article when it has one.
	#[must_use]
	pub fn with_article(self) -> String {
		match self.article {
			Article::None => self.name.to_owned(),
			article => format!("{} {}", article.as_str(), self.name),
		}
	}
}

/// Expected element at one position in a generated structural pattern.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PatternExpectation {
	/// An exact significant spelling.
	Exact(&'static str),
	/// A typed syntax-node capture.
	Capture(Noun),
	/// The pattern had ended, so remaining input is unexpected.
	End,
}

/// Language vocabulary generated alongside one HIR lowering implementation.
///
/// This is deliberately a static trait: generated zero-sized vocabulary values
/// decode schema-scoped IDs without a runtime catalogue or registry.
pub trait DiagnosticVocabulary {
	/// HIR schema whose IDs this vocabulary decodes.
	fn hir_schema() -> SchemaFingerprint;

	/// Syntax schema whose role IDs this vocabulary decodes.
	fn syntax_schema() -> SyntaxSchemaFingerprint;

	/// Decodes a HIR target into its presentation noun.
	fn target(target: HirTargetId) -> Option<Noun>;

	/// Returns the target constructed by a generated product field.
	fn field_target(field: HirFieldId) -> Option<Noun>;

	/// Decodes a syntax role into its grammar-defined name.
	fn syntax_role(role: SyntaxRoleId) -> Option<&'static str>;

	/// Describes one position in a target's generated recognition pattern.
	fn pattern_expectation(target: HirTargetId, pattern_index: u32) -> Option<PatternExpectation>;
}
