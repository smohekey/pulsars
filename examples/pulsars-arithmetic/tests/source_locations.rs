use pulsars_arithmetic::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::{SyntaxAnchor, SyntaxInsertion};

#[test]
fn recursive_category_roles_and_operator_tokens_have_logical_locations() {
	let root = ast::parse("1 + 2 * 3");
	let locations = ast::source_locations(&root, "expression");

	let lhs = SyntaxAnchor::root().child(SyntaxRole::BinaryLhs.id(), 0);
	let operator = SyntaxAnchor::root().child(SyntaxRole::BinaryOperator.id(), 0);
	let rhs = SyntaxAnchor::root().child(SyntaxRole::BinaryRhs.id(), 0);
	let nested_operator = rhs.child(SyntaxRole::BinaryOperator.id(), 0);

	assert_eq!(
		locations
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &lhs)
			.unwrap()
			.unwrap()
			.range(),
		0..1
	);
	assert_eq!(
		locations
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &operator)
			.unwrap()
			.unwrap()
			.range(),
		2..3
	);
	assert_eq!(
		locations
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &rhs)
			.unwrap()
			.unwrap()
			.range(),
		3..9
	);
	assert_eq!(
		locations
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &nested_operator)
			.unwrap()
			.unwrap()
			.range(),
		6..7
	);
}

#[test]
fn incomplete_pratt_operands_keep_a_precise_insertion_boundary() {
	let root = ast::parse("1 +");
	let locations = ast::source_locations(&root, "expression");
	let insertion = SyntaxInsertion::new(SyntaxAnchor::root(), SyntaxRole::BinaryRhs.id(), 0);

	assert_eq!(
		locations
			.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
			.unwrap()
			.unwrap()
			.range(),
		3..3
	);
}

#[test]
fn empty_call_arguments_resolve_between_the_delimiters() {
	let insertion = SyntaxInsertion::new(SyntaxAnchor::root(), SyntaxRole::CallArgument.id(), 0);
	for source in ["f()", "f(   )"] {
		let root = ast::parse(source);
		let locations = ast::source_locations(&root, "expression");
		assert_eq!(
			locations
				.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
				.unwrap()
				.unwrap()
				.range(),
			2..2,
			"argument insertion should stay immediately after `(` in {source:?}"
		);
	}
}
