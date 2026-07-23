//! JSON, generated in full from the grammar in `build.rs`.
//!
//! The smallest end-to-end example: grammar → lexer + parse table + typed AST, with
//! nothing hand-written. Start here, then read `examples/pulsars-arithmetic` for Pratt
//! expressions and the harder machinery.

include!(concat!(env!("OUT_DIR"), "/json.rs"));

/// The typed AST: a newtype per syntax kind (`Object`, `Member`, …) with role
/// accessors and mutators, plus a `Value` enum over the transparent `value` category.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/json_ast.rs"));
}
