//! Parsing through the Pratt rule: losslessness, and the shape of the tree it builds.
//!
//! The property worth seeing here is **flatness**. In a classic precedence-tier
//! grammar, `1+2*3` nests through one rule per precedence level (`expr → term →
//! factor → …`), and the tree records that scaffolding forever. A Pratt rule binds by
//! power instead, so the tree records only the operators that were actually there.

use pulsars_arithmetic::{rule_kind, table, token_id, Arithmetic};
use pulsars_syntax::{Cursor, ParseTable};

fn parse(table: &ParseTable, source: &str) -> (String, usize, Cursor<Arithmetic>) {
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Arithmetic, _, _>(table, source, token_id, rule_kind);
	(tree.text(), diagnostics.len(), tree.cursor())
}

/// The node-kind shape with tokens dropped — so precedence and associativity are
/// legible without operator and paren noise.
fn shape(cursor: &Cursor<Arithmetic>) -> String {
	if cursor.is_token() {
		return String::new();
	}
	let kids: Vec<String> = cursor
		.children()
		.iter()
		.filter(|c| !c.is_token())
		.map(shape)
		.collect();
	if kids.is_empty() {
		cursor.kind().to_string()
	} else {
		format!("{}({})", cursor.kind(), kids.join(","))
	}
}

fn shape_of(table: &ParseTable, source: &str) -> String {
	let (_, errors, cursor) = parse(table, source);
	assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	shape(&cursor)
}

#[test]
fn expressions_round_trip_losslessly() {
	let table = table();

	for source in [
		"42",
		"1+2*3",
		"10-2-3",
		"(1+2)*3",
		"~5",
		"5!",
		"~5! + 1",
		"  1 + 2 * ( 3 - 4 )  ",
		"1 / 2 / 3",
		"a ? b : c",
		"f(1, 2, 3)",
		"a[1]",
		"a.b.c",
		"f(a)[0].b ? ~x! : 1 + 2",
		"1\n\t+\t2",
	] {
		let (text, errors, _) = parse(&table, source);
		assert_eq!(text, source, "round trip failed for {source:?}");
		assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	}
}

#[test]
fn precedence_falls_out_of_the_binding_powers() {
	let table = table();

	// `*` binds tighter than `+`, so it is the *inner* node — with no tier rules in
	// between, which is the whole point.
	assert_eq!(
		shape_of(&table, "1+2*3"),
		"binary(primary,binary(primary,primary))"
	);
	assert_eq!(
		shape_of(&table, "1*2+3"),
		"binary(binary(primary,primary),primary)"
	);

	// Parentheses regain control by nesting the rule, not by a precedence tier.
	assert_eq!(
		shape_of(&table, "(1+2)*3"),
		// `paren` sits under `primary`: parenthesised groups are reached through the
		// Pratt rule's atom, like any other operand.
		"binary(primary(paren(binary(primary,primary))),primary)"
	);
}

#[test]
fn associativity_falls_out_of_the_binding_powers() {
	let table = table();

	// Left-associative: right power above left, so `10-2-3` is `(10-2)-3`.
	assert_eq!(
		shape_of(&table, "10-2-3"),
		"binary(binary(primary,primary),primary)"
	);

	// The ternary is right-associative (right power *below* left), so a nested
	// conditional lands in the alternate rather than wrapping the whole expression.
	assert_eq!(
		shape_of(&table, "a ? b : c ? d : e"),
		"conditional(primary,primary,conditional(primary,primary,primary))"
	);
}

#[test]
fn prefix_and_postfix_bind_tighter_than_any_infix() {
	let table = table();

	// `~5! + 1` is `(~(5!)) + 1`: postfix binds tightest, then prefix, then `+`.
	assert_eq!(
		shape_of(&table, "~5! + 1"),
		"binary(unary(unary(primary)),primary)"
	);
}

#[test]
fn postfix_shaped_operators_chain_left() {
	let table = table();

	// `f(a)[0].b` — call, index and member all bind at the same tightest power, so
	// they chain left-to-right, each taking the previous result as its object.
	assert_eq!(
		shape_of(&table, "f(a)[0].b"),
		"member(index(call(primary,primary),primary))"
	);
}

#[test]
fn malformed_input_still_round_trips_with_diagnostics() {
	let table = table();

	for source in ["(1 + 2", "1 + * 2", "1 2", "+", "a[", "a[1", "1 ?"] {
		let (text, errors, _) = parse(&table, source);
		assert_eq!(text, source, "lossless recovery failed for {source:?}");
		assert!(errors > 0, "expected a diagnostic for {source:?}");
	}
}

#[test]
fn known_gap_truncated_pratt_operands_are_not_diagnosed() {
	// KNOWN BUG, pinned here so a fix is noticed rather than silently changing behaviour.
	//
	// When the Pratt climb reaches end-of-input where an operand or a closing token was
	// expected, most operator forms stop without emitting a diagnostic. The tree stays
	// lossless and the missing role reads back as `None`, but the parse reports
	// *success* — so a consumer treating "no diagnostics" as "valid" accepts `f(` with
	// no argument list and no closing paren.
	//
	// It is not uniform, which is the strongest sign it is an oversight rather than a
	// decision. Enforced today: `index` requires its `]` (`a[` diagnoses), and the
	// ternary requires its `:` (`1 ?` diagnoses). Not enforced: an infix's right
	// operand, a prefix's operand, a call's argument list and `)`, a member's name, and
	// the ternary's alternate — all below.
	//
	// Contrast `(1 + 2` in the test above, which does diagnose: that unclosed paren is
	// caught on the ordinary LL(1) path, not the Pratt climb.
	let table = table();

	for source in ["1 +", "1 -", "~", "f(", "f(1,", "a.", "1 ? 2 :"] {
		let (text, errors, _) = parse(&table, source);
		assert_eq!(text, source, "still lossless for {source:?}");
		assert_eq!(
			errors, 0,
			"{source:?} now diagnoses — the gap is fixed, so move it to the test above"
		);
	}
}
