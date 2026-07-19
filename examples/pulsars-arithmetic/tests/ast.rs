//! The typed AST over a Pratt rule.
//!
//! The interesting part is that operand roles target a **category**. A `binary`'s `lhs`
//! is not "a primary" — it is any expression, so it reads back as the `Expr` enum and
//! lands on whichever operator node actually sits there. That is what makes walking a
//! flat Pratt tree pleasant: recursion follows the operands, not a tier hierarchy.

use pulsars_arithmetic::ast::{self, AstNode, Expr};

fn binary(source: &str) -> ast::Binary {
	match ast::parse(source) {
		Expr::Binary(node) => node,
		_ => panic!("expected `{source}` to parse as a binary"),
	}
}

// ── Operands resolve through the category ────────────────────────────────────

#[test]
fn operands_resolve_to_whichever_operator_node_is_there() {
	// `1 + 2 * 3` ⇒ Binary(lhs = Primary, rhs = Binary). Both operand roles target the
	// `expr` category, so one resolves to a leaf and the other to a nested operator
	// without either role being declared differently.
	let top = binary("1 + 2 * 3");

	assert!(matches!(top.lhs(), Some(Expr::Primary(_))));
	let Some(Expr::Binary(inner)) = top.rhs() else {
		panic!("rhs should be the nested `2 * 3`");
	};
	assert!(matches!(inner.lhs(), Some(Expr::Primary(_))));
	assert!(matches!(inner.rhs(), Some(Expr::Primary(_))));
}

#[test]
fn the_operator_token_distinguishes_nodes_of_the_same_kind() {
	// Every infix here produces `binary`; the operator-token role is what tells them
	// apart, and it is a role like any other — readable and settable.
	let plus = binary("a + b");
	assert_eq!(plus.operator().as_deref(), Some("+"));
	assert_eq!(binary("a * b").operator().as_deref(), Some("*"));

	// Editing it in place keeps the rest of the document byte-identical.
	assert!(plus.set_operator("-"));
	assert_eq!(plus.editor().borrow().text(), "a - b");
}

#[test]
fn prefix_and_postfix_nodes_carry_their_operator_and_operand() {
	let Expr::Unary(negated) = ast::parse("~a") else {
		panic!("expected a unary");
	};
	assert_eq!(negated.operator().as_deref(), Some("~"));
	assert!(matches!(negated.operand(), Some(Expr::Primary(_))));

	// Postfix produces the same kind, distinguished only by its operator token.
	let Expr::Unary(factorial) = ast::parse("a!") else {
		panic!("expected a unary");
	};
	assert_eq!(factorial.operator().as_deref(), Some("!"));
}

#[test]
fn the_ternary_exposes_all_three_operands() {
	let Expr::Conditional(conditional) = ast::parse("a ? b : c") else {
		panic!("expected a conditional");
	};

	assert!(matches!(conditional.condition(), Some(Expr::Primary(_))));
	assert!(matches!(conditional.consequent(), Some(Expr::Primary(_))));
	assert!(matches!(conditional.alternate(), Some(Expr::Primary(_))));
}

#[test]
fn member_and_index_expose_their_object() {
	let Expr::Member(member) = ast::parse("a.b") else {
		panic!("expected a member");
	};
	assert!(matches!(member.object(), Some(Expr::Primary(_))));
	assert_eq!(member.property().as_deref(), Some("b"));

	let Expr::Index(index) = ast::parse("a[0]") else {
		panic!("expected an index");
	};
	assert!(matches!(index.object(), Some(Expr::Primary(_))));
	assert!(matches!(index.index(), Some(Expr::Primary(_))));
}

// ── The `Many` operand role ──────────────────────────────────────────────────

#[test]
fn call_arguments_are_a_category_iterator_beside_the_callee() {
	// `call` has a single `callee` role *and* a `Many` `argument` role, both targeting
	// the same category. The generated accessor skips the callee by ordinal offset —
	// the case the role-ordinal logic exists for.
	let Expr::Call(call) = ast::parse("f(1, a + b, g(2))") else {
		panic!("expected a call");
	};

	assert!(matches!(call.callee(), Some(Expr::Primary(_))));

	let arguments: Vec<_> = call.argument().collect();
	assert_eq!(
		arguments.len(),
		3,
		"callee must not be counted as an argument"
	);
	assert!(matches!(arguments[0], Expr::Primary(_)));
	assert!(matches!(arguments[1], Expr::Binary(_)));
	assert!(matches!(arguments[2], Expr::Call(_)));
}

#[test]
fn a_pratt_many_role_gets_singularized_collection_mutators() {
	// The role is named `argument` and already singular, so the mutators keep it as-is
	// rather than the heuristic mangling it.
	let Expr::Call(call) = ast::parse("f(1)") else {
		panic!("expected a call");
	};

	let added = Expr::parse("2").expect("an expression parses standalone");
	assert!(call.push_argument(&added));

	assert_eq!(call.argument().count(), 2);
	assert!(
		call.editor().borrow().text().contains('2'),
		"document after push: {}",
		call.editor().borrow().text()
	);
}

#[test]
fn removing_an_argument_leaves_the_callee_alone() {
	let Expr::Call(call) = ast::parse("f(1, 2, 3)") else {
		panic!("expected a call");
	};

	assert!(call.remove_argument(1));

	assert_eq!(call.argument().count(), 2);
	assert!(
		matches!(call.callee(), Some(Expr::Primary(_))),
		"the callee should survive an argument removal"
	);
}
