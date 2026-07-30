use pulsars_modules::{hir, syntax::ast};

fn lower(source: &str) -> (hir::HirRoot, pulsars_hir::Diagnostics) {
	let (module, parse_diagnostics) = ast::parse_with_diagnostics(source);
	assert!(parse_diagnostics.is_empty(), "{parse_diagnostics:?}");

	let (lowered, diagnostics) = hir::lower(&module);
	(lowered.into_value(), diagnostics)
}

#[test]
fn generated_syntax_lowers_through_typed_roles() {
	let (module, diagnostics) = lower(
		"\
import math;
import values;
let result = math.double(values.answer + 1);
",
	);

	assert!(diagnostics.is_empty(), "{diagnostics:?}");
	let hir::Module::ModuleBody(body) = module else {
		panic!("expected a complete module body");
	};
	assert_eq!(body.imports().len(), 2);
	assert_eq!(body.definitions().len(), 1);
}

#[test]
fn trivia_does_not_change_the_hir_content_address() {
	let (compact, compact_diagnostics) = lower("import math;let result=math.double(1+2);");
	let (spaced, spaced_diagnostics) = lower("import math;\n\nlet result = math.double(1 + 2);\n");

	assert!(compact_diagnostics.is_empty());
	assert!(spaced_diagnostics.is_empty());
	assert_eq!(compact, spaced);
	assert_eq!(compact.content_id(), spaced.content_id());
}

#[test]
fn a_semantic_leaf_edit_changes_the_hir_content_address() {
	let (one, _) = lower("let result = 1;");
	let (two, _) = lower("let result = 2;");

	assert_ne!(one, two);
	assert_ne!(one.content_id(), two.content_id());
}
