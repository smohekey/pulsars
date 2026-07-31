use pulsars_modules::{hir, syntax::ast};
use pulsars_syntax::AstNode;

fn parse(source: &str) -> ast::Module {
	let (module, parse_diagnostics) = ast::parse_with_diagnostics(source);
	assert!(parse_diagnostics.is_empty(), "{parse_diagnostics:?}");
	module
}

fn lower_module(module: &ast::Module) -> (hir::HirRoot, pulsars_hir::Diagnostics) {
	let (lowered, diagnostics) = hir::lower(module);
	(lowered.into_value(), diagnostics)
}

fn lower(source: &str) -> (hir::HirRoot, pulsars_hir::Diagnostics) {
	lower_module(&parse(source))
}

fn first_addition(module: &ast::Module) -> ast::Addition {
	let value = module
		.definitions()
		.next()
		.and_then(|definition| definition.value())
		.expect("fixture has a definition value");
	let ast::Expression::Addition(addition) = value else {
		panic!("fixture value should be an addition");
	};
	addition
}

fn first_lowered_expression(module: &hir::HirRoot) -> &hir::Expression {
	let hir::Module::ModuleBody(body) = module else {
		panic!("fixture should lower to a complete module body");
	};
	body
		.definitions()
		.first()
		.expect("fixture has a lowered definition")
		.value()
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

#[test]
fn singular_operator_match_selects_the_addition_target() {
	let (module, diagnostics) = lower("let result = 1 + 2;");

	assert!(diagnostics.is_empty());
	assert!(matches!(
		first_lowered_expression(&module).variant(),
		hir::ExpressionVariant::Addition(_)
	));
}

#[test]
fn singular_operator_mismatch_falls_through_without_a_failure() {
	let module = parse("let result = 1 + 2;");
	assert!(first_addition(&module).set_operator("-"));

	let (lowered, diagnostics) = lower_module(&module);
	assert!(diagnostics.is_empty());
	assert!(matches!(
		first_lowered_expression(&lowered).variant(),
		hir::ExpressionVariant::UnknownExpression(_)
	));
}

#[test]
fn a_missing_singular_operator_follows_the_no_match_fallback() {
	let module = parse("let result = 1+2;");
	let addition = first_addition(&module);
	assert_eq!(
		addition.editor().borrow().child_count(addition.handle()),
		Some(3)
	);
	assert!(addition
		.editor()
		.borrow_mut()
		.remove_child(addition.handle(), 1));

	let (lowered, diagnostics) = lower_module(&module);
	assert!(diagnostics.is_empty());
	assert!(matches!(
		first_lowered_expression(&lowered).variant(),
		hir::ExpressionVariant::UnknownExpression(_)
	));
}

#[test]
fn dependent_failure_after_operator_match_uses_recovery_not_fallthrough() {
	let module = parse("let result = 1+2;");
	let addition = first_addition(&module);
	assert_eq!(
		addition.editor().borrow().child_count(addition.handle()),
		Some(3)
	);
	assert!(addition
		.editor()
		.borrow_mut()
		.remove_child(addition.handle(), 2));

	let (lowered, diagnostics) = lower_module(&module);
	assert_eq!(diagnostics.len(), 1);
	assert!(matches!(
		diagnostics.iter().next().map(pulsars_hir::Diagnostic::kind),
		Some(pulsars_hir::DiagnosticKind::MissingRole { .. })
	));
	assert!(matches!(
		first_lowered_expression(&lowered).variant(),
		hir::ExpressionVariant::UnknownExpression(_)
	));
}
