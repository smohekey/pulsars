#[test]
fn generated_hir_builders_are_checked_at_compile_time() {
	let tests = trybuild::TestCases::new();
	tests.pass("tests/ui/hir_values/pass.rs");
	tests.compile_fail("tests/ui/hir_values/fail/*.rs");
}
