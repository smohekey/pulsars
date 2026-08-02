//! Generated syntax and HIR for the multi-module compiler-framework example.

pub use pulsars_modules_syntax as syntax;

/// Compiler-facing artifacts, workspace state, and resolver integration.
pub mod compiler;

/// Semantic HIR values and the generated typed lowerer.
pub mod hir {
	use pulsars_modules_syntax::ast as syntax;

	include!(concat!(env!("OUT_DIR"), "/modules_hir.rs"));
}

#[cfg(test)]
#[allow(dead_code)]
mod fieldless_hir {
	use pulsars_modules_syntax::role_free::ast as syntax;

	include!(concat!(env!("OUT_DIR"), "/fieldless_hir.rs"));

	#[test]
	fn vocabulary_has_no_field_targets() {
		assert!(
			<Vocabulary as pulsars_hir::DiagnosticVocabulary>::field_target(
				pulsars_hir::HirFieldId::new(0),
			)
			.is_none()
		);
	}
}
