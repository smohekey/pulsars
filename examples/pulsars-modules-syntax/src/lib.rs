//! Generated parser and typed AST for the compiler-framework modules example.

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

/// Typed views over the generated lossless syntax tree.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/modules_ast.rs"));
}

/// Role-free fixture whose root intentionally shares the runtime `SyntaxTree` name.
#[doc(hidden)]
pub mod role_free {
	include!(concat!(env!("OUT_DIR"), "/role_free.rs"));

	pub mod ast {
		include!(concat!(env!("OUT_DIR"), "/role_free_ast.rs"));
	}
}
