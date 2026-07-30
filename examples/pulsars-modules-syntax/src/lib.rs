//! Generated parser and typed AST for the compiler-framework modules example.

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

/// Typed views over the generated lossless syntax tree.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/modules_ast.rs"));
}
