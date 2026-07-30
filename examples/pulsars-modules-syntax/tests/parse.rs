use pulsars_modules_syntax::ast::{self, AstNode};

#[test]
fn parses_a_module_and_reconstructs_its_immutable_snapshot() {
	let source = "\
import math;
import values;
let result = math.double(values.answer + 1);
";
	let (module, diagnostics) = ast::parse_with_diagnostics(source);

	assert!(diagnostics.is_empty(), "{diagnostics:?}");
	assert_eq!(module.imports().count(), 2);
	assert_eq!(module.definitions().count(), 1);

	let snapshot = module
		.syntax()
		.expect("parsed module should remain current");
	assert_eq!(module.editor().borrow().text(), source);

	let rebuilt = ast::from_syntax(snapshot.clone()).expect("snapshot should be a module");
	assert_eq!(
		rebuilt
			.syntax()
			.expect("rebuilt module should remain current")
			.content_id(),
		snapshot.content_id()
	);
}

#[test]
fn malformed_source_is_lossless_and_reports_diagnostics() {
	let source = "import ;\nlet value = call(\n";
	let (module, diagnostics) = ast::parse_with_diagnostics(source);

	assert!(!diagnostics.is_empty());
	assert_eq!(module.editor().borrow().text(), source);
}
