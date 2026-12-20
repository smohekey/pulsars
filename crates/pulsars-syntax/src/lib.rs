//! The runtime for a **pulsars** parser: a language-agnostic, lossless, resilient parsing
//! engine driven by a serialized parse table.
//!
//! A grammar is written and compiled with the companion `pulsars-syntax-builder` crate,
//! which emits a [`ParseTable`] plus the small [`Language`] / [`TokenKind`] /
//! [`SyntaxKind`] glue. This crate turns that table and an input string into a green tree
//! with [`parse`]:
//!
//! - **Lossless** — every byte of the source, whitespace and comments included, is kept in
//!   the tree as trivia, so [`SyntaxTree::text`] reproduces the input exactly.
//! - **Resilient** — [`parse`] always returns a tree, never a hard failure: malformed input
//!   recovers into error nodes (with [`Diagnostic`]s) so tooling keeps working on a broken
//!   document.
//! - **Forking** — the byte-level driver runs straight-line on an LL(1) grammar and forks
//!   only at genuine conflicts, so one engine serves LL(1) and ambiguous grammars alike.
//!
//! Read the tree with a [`Cursor`], edit it by stable [`Handle`] through a [`SyntaxEditor`],
//! inspect it without trivia through [`Syntax::non_trivial`], or materialize a trivia-free tree
//! with [`strip_trivia`]. A table (de)serializes via [`ParseTable::serialize`] /
//! [`ParseTable::deserialize`], so a compiled language can ship as bytes.
//!
//! See the `examples/` in the repository — `pulsars-json` (a tutorial) and
//! `pulsars-arithmetic` (Pratt expressions) — for complete grammars end to end.

mod ast_cast;
mod ast_node;
mod builder;
mod cache;
mod content;
mod cursor;
mod driver;
mod editor;
mod erased;
mod gss;
mod language;
mod metadata;
mod node;
mod non_trivial;
mod pratt;
mod role_boundaries;
mod role_source;
mod serialize;
mod source;
mod source_locations;
mod strip;
mod symbol;
mod syntax;
mod syntax_kind;
mod syntax_tree;
mod table;
mod token;
mod token_kind;
mod token_mode;
mod token_reader;

pub use self::{
	ast_cast::AstCastFrom,
	ast_node::{AstNode, AstTypeId},
	builder::Diagnostic,
	cache::Cache,
	content::{diagnostics_content_id, SyntaxContentId},
	cursor::Cursor,
	driver::{parse, parse_fragment, parse_fragment_tree, token_ids},
	editor::{Handle, SharedEditor, SyntaxEditor},
	erased::ErasedNode,
	language::Language,
	metadata::{
		SyntaxCardinality, SyntaxCategorySchema, SyntaxNodeSchema, SyntaxRoleSchema, SyntaxRoleTarget,
		SyntaxSchema, SyntaxTokenSchema,
	},
	node::Node,
	non_trivial::{NonTrivial, NonTrivialEvent},
	pratt::{LedForm, PrattAtom, PrattLed, PrattPrefix, PrattSpec},
	role_source::{
		AstRole, Cardinality, CardinalityMarker, Many, NodeRoleTarget, One, Optional, RoleSource,
		RoleTarget, TokenRoleTarget,
	},
	serialize::{deserialize_tree, serialize_tree, SerializeError},
	source::Source,
	source_locations::{
		SourceLocation, SourceLocations, SyntaxAnchor, SyntaxInsertion, SyntaxRoleId,
		SyntaxSchemaFingerprint, SyntaxSchemaMismatch, SyntaxStep,
	},
	strip::{strip_trivia, strip_trivia_in},
	symbol::Symbol,
	syntax::Syntax,
	syntax_kind::SyntaxKind,
	syntax_tree::SyntaxTree,
	table::{DeserializeError, Event, ParseTable, Predicate, TriviaPolicy, INHERIT_MODE},
	token::Token,
	token_kind::TokenKind,
	token_mode::TokenMode,
	token_reader::TokenReader,
};

#[doc(hidden)]
pub mod __reexported {
	pub use bytemuck;
	pub use flate2;
	pub use regex_automata;
}
