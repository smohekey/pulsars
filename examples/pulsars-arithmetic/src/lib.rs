//! An arithmetic-expression language with a **Pratt** expression rule, generated in
//! full from the grammar in `build.rs`.
//!
//! The harder of the two examples. Read `examples/pulsars-json` first for the basic
//! constructs; this one is about precedence, associativity and operator forms falling
//! out of binding powers rather than grammar shape — and the flat tree that results.

include!(concat!(env!("OUT_DIR"), "/arithmetic.rs"));

/// The typed AST: a newtype per operator kind (`Binary`, `Unary`, `Call`, …) with role
/// accessors, plus an `Expr` enum over the transparent `expr` category — so an operand
/// role reads back as whichever operator node actually sits there.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/arithmetic_ast.rs"));
}
