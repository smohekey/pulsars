//! A deliberately non-LL(1) language: one that needs the parser to fork.
//!
//! `(a)` and `(a) => b` are indistinguishable until the `=>`, so this grammar has no
//! LL(1) table and exists to exercise the forking driver and its code-generation path.
//! It is a fixture, not a tutorial — see `examples/pulsars-json` and
//! `examples/pulsars-arithmetic` for those.

include!(concat!(env!("OUT_DIR"), "/arrow.rs"));

/// The typed AST, generated the same way it is for an LL(1) language — the forking
/// front-end changes how the tree is *found*, not what it looks like.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/arrow_ast.rs"));
}
