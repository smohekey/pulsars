use pulsars_arrow::role_regions::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::{SyntaxAnchor, SyntaxInsertion};

fn insertion(branch: SyntaxRole, role: SyntaxRole) -> SyntaxInsertion {
	insertion_at(branch, role, 0)
}

fn insertion_at(branch: SyntaxRole, role: SyntaxRole, index: u32) -> SyntaxInsertion {
	SyntaxInsertion::new(SyntaxAnchor::root().child(branch.id(), 0), role.id(), index)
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

#[test]
fn repeated_capture_append_stays_before_trailing_syntax() {
	let insertion = insertion_at(
		SyntaxRole::DocumentBoundedRepeat,
		SyntaxRole::BoundedRepeatCaseValues,
		2,
	);
	assert_eq!(range("obrbq", &insertion), 4..4);
	assert_eq!(range("obrb  \nq", &insertion), 4..4);
}

#[test]
fn nested_nullable_capture_uses_the_innermost_region() {
	let insertion = insertion(
		SyntaxRole::DocumentNestedNullable,
		SyntaxRole::NestedNullableCaseValue,
	);
	assert_eq!(range("n", &insertion), 1..1);
	assert_eq!(range("n  \n", &insertion), 1..1);
	assert_eq!(range("x", &insertion), 0..0);
}
