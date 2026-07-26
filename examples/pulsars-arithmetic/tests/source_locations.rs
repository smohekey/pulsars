use pulsars_arithmetic::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::SyntaxAnchor;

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
