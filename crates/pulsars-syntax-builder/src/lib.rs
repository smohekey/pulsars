//! The grammar front-end for **pulsars**: a builder DSL that describes a language, plus the
//! code generator that turns it into a parser.
//!
//! A grammar is ordinary Rust — terminals ([`token`], [`regex()`]) and rules ([`rule`])
//! composed with combinators ([`seq`], [`alt`], [`repeat`], [`opt`], and the [`pratt`]
//! precedence-climbing family) — assembled through [`Grammar::build`] into a [`Language`].
//! From a `Language` you get either:
//!
//! - a [`ParseTable`] to drive at runtime, via [`Language::compile`] (requires LL(1)) or
//!   [`Language::compile_forking`] (allows the conflicts the forking driver resolves); or
//! - **generated source** — the table, lexer, kind enums, and a typed AST — via
//!   [`Language::generate`] and [`Language::generate_ast`], the usual `build.rs` path, so a
//!   language ships as plain code with nothing hand-written.
//!
//! The engine is **language-agnostic**: nothing here is specific to any target language.
//! Grammar-shape mistakes (an undefined rule, an invalid category, a non-LL(1) conflict under
//! `compile`, or a nested `pratt` / `category`) are reported as a [`LanguageError`], not a panic.
//!
//! See `examples/pulsars-json` (a tutorial LL(1) grammar) and `examples/pulsars-arithmetic`
//! (Pratt expressions) in the repository for complete `build.rs` grammars.

mod codegen;
mod compile;
mod context;
mod expression;
mod language;
mod language_error;
mod non_terminal;
mod roles;
mod terminal;

pub use self::{
	context::{node, rule, terminal, with_config, Grammar},
	expression::{
		alt, call, cast, category, index, infix, infix_rep, infix_rep_trailing, infix_seq, member,
		name_slot, named, named_as, opt, opt_greedy, optional_index, postfix, postfix_guarded,
		postfix_no_break, pratt, prefix, repeat, repeat1, seq, tail_led, ternary, Expression,
		OperatorPosition, Pratt, PrattOperator, PrattRole, RoleSlot,
	},
	language::Language,
	language_error::{
		CategoryMemberError, CategoryMemberShape, Conflict, LanguageError, PrattRoleLayoutError,
		RoleCollision, RoleSelectorOverlap,
	},
	non_terminal::Rule,
	roles::{Cardinality, Role, RoleTarget},
	terminal::{
		adjacent, adjacent_gap, all, any, assert, break_before, named_regex, named_token,
		no_break_before, not, not_followed_by_one_of, not_when_followed_by, regex, token, token_in,
		trivia_regex, Guard, Terminal,
	},
};

// The compiled-table types live in the runtime crate; re-export them so the
// builder's public API (and consumers) get them from one place.
pub use pulsars_syntax::{DeserializeError, Event, ParseTable, TriviaPolicy};

pub(crate) use pulsars_syntax::{
	LedForm, PrattAtom, PrattLed, PrattPrefix, PrattSpec, Predicate, Symbol,
};
