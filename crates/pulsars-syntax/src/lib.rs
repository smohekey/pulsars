mod builder;
mod cache;
mod cursor;
mod driver;
mod editor;
mod erased;
mod gss;
mod language;
mod node;
mod parse_driver;
mod pratt;
mod runtime_role;
mod serialize;
mod source;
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
	builder::Diagnostic,
	cache::Cache,
	cursor::Cursor,
	driver::{parse, parse_fragment, token_ids},
	editor::{Handle, SyntaxEditor},
	erased::ErasedNode,
	language::Language,
	node::Node,
	parse_driver::ParseDriver,
	pratt::{LedForm, PrattAtom, PrattLed, PrattPrefix, PrattSpec},
	runtime_role::{RoleArity, RoleSpec},
	serialize::{deserialize_tree, serialize_tree, SerializeError},
	source::Source,
	strip::{strip_trivia, strip_trivia_with},
	symbol::Symbol,
	syntax::Syntax,
	syntax_kind::SyntaxKind,
	syntax_tree::SyntaxTree,
	table::{DeserializeError, Event, ParseTable, TriviaPolicy, INHERIT_MODE},
	token::Token,
	token_kind::TokenKind,
	token_mode::TokenMode,
	token_reader::TokenReader,
};

pub(crate) use self::parse_driver::EventDriver;

pub use pulsars_syntax_macros::TokenKind;

#[doc(hidden)]
pub mod __reexported {
	pub use flate2;
	pub use maligned;
	pub use regex_automata;
}
