//! The break-sensitive postfix led (`postfix_restricted`), exercised for the first time,
//! against the plain `postfix` for contrast.
//!
//! `expr = pratt(word, [postfix(Bang, unary, 5)])`. When the led is restricted, a break
//! before the operator drops it, so the operator token is left unconsumed (a diagnostic);
//! the plain led binds across the break.
//!
//! The restricted led scans the same gap the plain break guard does, with the same defect:
//! it counts only `\n`/`\r`, not the Unicode separators (the second site of A3). One case
//! pins that.

use pulsars_syntax::ParseTable;

macro_rules! parsed {
	($module:path, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) = pulsars_syntax::parse::<lang::RestrictedLed, _, _>(
			table,
			$source,
			lang::token_id,
			lang::rule_kind,
		);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn a_break_before_the_operator_drops_the_restricted_led() {
	use pulsars_arrow::restricted_led::{plain, restricted};

	let restricted_table = restricted::table();
	let plain_table = plain::table();

	// Same line: the postfix binds, whether restricted or not.
	let (text, errors) = parsed!(restricted, &restricted_table, "a!");
	assert_eq!(text, "a!");
	assert_eq!(errors, 0, "no break, so the restricted postfix binds");

	// A break before the operator drops the restricted led; the `!` is then unconsumed.
	let (text, errors) = parsed!(restricted, &restricted_table, "a\n!");
	assert_eq!(text, "a\n!", "recovery stays lossless");
	assert!(
		errors > 0,
		"a break drops the led, leaving the operator stranded"
	);

	// The plain postfix binds across the same break — so it is the restriction that strands it.
	let (text, errors) = parsed!(plain, &plain_table, "a\n!");
	assert_eq!(text, "a\n!");
	assert_eq!(errors, 0, "the unrestricted postfix binds across a break");
}

#[test]
fn a_unicode_separator_does_not_drop_the_restricted_led_today() {
	// PINNED DEFECT (A3, second site). U+2028 before the operator should count as a break and
	// drop the restricted led, but the led's scan counts only `\n`/`\r`, so it binds anyway.
	// Asserts today's wrong answer; unifying the engine's notion of a break flips it.
	use pulsars_arrow::restricted_led::restricted;

	let table = restricted::table();

	let (text, errors) = parsed!(restricted, &table, "a\u{2028}!");
	assert_eq!(text, "a\u{2028}!", "recovery stays lossless regardless");
	assert_eq!(
		errors, 0,
		"A3: U+2028 is not counted as a break, so the restricted led binds"
	);
}
