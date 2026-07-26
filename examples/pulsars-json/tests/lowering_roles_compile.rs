#[test]
fn generated_role_types_are_checked_at_compile_time() {
	let tests = trybuild::TestCases::new();
	tests.pass("tests/ui/lowering_roles/pass.rs");
	tests.compile_fail("tests/ui/lowering_roles/fail/*.rs");
}
