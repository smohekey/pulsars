//! Generated syntax and HIR for the multi-module compiler-framework example.

pub use pulsars_modules_syntax as syntax;

/// Semantic HIR values and the generated typed lowerer.
pub mod hir {
	use pulsars_modules_syntax::ast as syntax;

	include!(concat!(env!("OUT_DIR"), "/modules_hir.rs"));
}
