use pulsars_arrow::role_regions::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::{SyntaxAnchor, SyntaxInsertion};

fn insertion(branch: SyntaxRole, role: SyntaxRole) -> SyntaxInsertion {
	SyntaxInsertion::new(SyntaxAnchor::root().child(branch.id(), 0), role.id(), 0)
}

fn range(source: &str, insertion: &SyntaxInsertion) -> std::ops::Range<usize> {
	let root = ast::parse(source);
	ast::source_locations(&root, "fixture")
		.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, insertion)
		.unwrap()
		.unwrap()
		.range()
}

#[test]
fn alternate_capture_starts_after_its_branch_prefix() {
	let insertion = insertion(
		SyntaxRole::DocumentAlternate,
		SyntaxRole::AlternateCaseValue,
	);
	assert_eq!(range("a", &insertion), 1..1);
	assert_eq!(range("a  \n", &insertion), 1..1);
	assert_eq!(range("c", &insertion), 0..0);
}

#[test]
fn optional_capture_uses_its_local_region_and_reached_prefix() {
	let insertion = insertion(SyntaxRole::DocumentOptional, SyntaxRole::OptionalCaseValue);
	assert_eq!(range("q", &insertion), 1..1);
	assert_eq!(range("q  \n", &insertion), 1..1);
	assert_eq!(range("qo", &insertion), 2..2);
}

#[test]
fn repeated_capture_uses_its_local_region_and_reached_prefix() {
	let insertion = insertion(SyntaxRole::DocumentRepeated, SyntaxRole::RepeatedCaseValues);
	assert_eq!(range("s", &insertion), 1..1);
	assert_eq!(range("s  \n", &insertion), 1..1);
	assert_eq!(range("sr", &insertion), 2..2);
}
