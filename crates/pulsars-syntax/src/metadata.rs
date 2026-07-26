//! Static, generated syntax metadata for consumers that should not depend on a
//! language's Rust AST wrapper.
//!
//! The grammar builder emits one [`SyntaxSchema`] beside every generated parser.
//! Lowering engines can therefore validate role names and cardinalities at build
//! time, then project the lossless green tree without knowing the generated Rust
//! kind enums.

/// The cardinality of a named syntax role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxCardinality {
	One,
	Optional,
	Many,
}

/// What a named syntax role selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxRoleTarget {
	Node(&'static str),
	Category(&'static str),
	Token(&'static str),
	AnyToken,
}

/// One named child role on a syntax node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxRoleSchema {
	pub name: &'static str,
	pub target: SyntaxRoleTarget,
	pub cardinality: SyntaxCardinality,
}

/// One concrete syntax-node kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxNodeSchema {
	pub name: &'static str,
	pub roles: &'static [SyntaxRoleSchema],
}

/// One token kind, including whether the grammar classifies it as trivia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxTokenSchema {
	pub name: &'static str,
	pub trivia: bool,
}

/// A transparent syntax category and the concrete node kinds it accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxCategorySchema {
	pub name: &'static str,
	pub members: &'static [&'static str],
}

/// Complete public metadata for one generated language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxSchema {
	pub language: &'static str,
	pub nodes: &'static [SyntaxNodeSchema],
	pub tokens: &'static [SyntaxTokenSchema],
	pub categories: &'static [SyntaxCategorySchema],
}

impl SyntaxSchema {
	pub fn node(&self, name: &str) -> Option<&'static SyntaxNodeSchema> {
		self.nodes.iter().find(|node| node.name == name)
	}

	pub fn token(&self, name: &str) -> Option<&'static SyntaxTokenSchema> {
		self.tokens.iter().find(|token| token.name == name)
	}

	pub fn category(&self, name: &str) -> Option<&'static SyntaxCategorySchema> {
		self
			.categories
			.iter()
			.find(|category| category.name == name)
	}

	pub fn target_accepts_node(&self, target: SyntaxRoleTarget, kind: &str) -> bool {
		match target {
			SyntaxRoleTarget::Node(expected) => expected == kind,
			SyntaxRoleTarget::Category(name) => self
				.category(name)
				.is_some_and(|category| category.members.contains(&kind)),
			SyntaxRoleTarget::Token(_) | SyntaxRoleTarget::AnyToken => false,
		}
	}
}
