//! A pratt led carrying an arbitrary predicate — the generalisation of the old `restricted:
//! bool`. Here the guard is `adjacent_gap()`: the postfix `!` binds only when it *touches* its
//! operand, so `a!` is a unary but `a !` leaves the `!` stranded. The plain postfix binds
//! either way, so the difference is attributable to the guard.

use pulsars_syntax::ParseTable;

macro_rules! parsed {
	($module:path, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) = pulsars_syntax::parse::<lang::AdjacentLed, _, _>(
			table,
			$source,
			lang::token_id,
			lang::rule_kind,
		);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn an_adjacency_gated_led_binds_only_when_it_touches_its_operand() {
	use pulsars_arrow::adjacent_led::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Touching: the guard holds, the postfix binds.
	let (text, errors) = parsed!(guarded, &guarded_table, "a!");
	assert_eq!(text, "a!");
	assert_eq!(errors, 0, "an adjacent operator binds");

	// A gap before the operator: the guard fails, the led is dropped, and the `!` is stranded.
	let (text, errors) = parsed!(guarded, &guarded_table, "a !");
	assert_eq!(text, "a !", "recovery stays lossless");
	assert!(errors > 0, "a gap drops the adjacency-gated led");

	// The plain postfix binds across the same gap — so it is the guard that strands the `!`.
	let (text, errors) = parsed!(plain, &plain_table, "a !");
	assert_eq!(text, "a !");
	assert_eq!(
		errors, 0,
		"the unguarded postfix binds regardless of the gap"
	);
}
