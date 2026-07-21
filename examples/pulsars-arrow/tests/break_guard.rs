//! The plain zero-width break guard (`no_line_terminator`), exercised for the first time.
//!
//! `root = word (no_line_terminator())? word`. With the guard, a line break in the gap kills
//! the reading; without it the identical input parses. Comparing the two attributes the
//! failure to the guard rather than to anything in the token stream — the same technique the
//! adjacency test uses.
//!
//! What counts as a break is the grammar's: this grammar's trivia declares a `breaking`
//! newline kind whose alphabet includes the Unicode LINE/PARAGRAPH separators, so the guard
//! fires on any of them. The engine holds no notion of a break of its own, so placement and
//! parsing cannot disagree about one (the mismatch A3 named is gone).

use pulsars_syntax::ParseTable;

macro_rules! parsed {
	($module:path, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) = pulsars_syntax::parse::<lang::BreakGuard, _, _>(
			table,
			$source,
			lang::token_id,
			lang::rule_kind,
		);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn a_break_in_the_gap_fails_the_guard() {
	use pulsars_arrow::break_guard::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Same line: the guard holds.
	let (text, errors) = parsed!(guarded, &guarded_table, "a b");
	assert_eq!(text, "a b");
	assert_eq!(errors, 0, "no break in the gap, so the guard holds");

	// An ASCII break in the gap kills the guarded reading. Recovery stays lossless.
	let (text, errors) = parsed!(guarded, &guarded_table, "a\nb");
	assert_eq!(text, "a\nb", "recovery reproduces every byte");
	assert!(
		errors > 0,
		"a newline before the second word must fail the guard"
	);

	// The identical input parses cleanly without the guard — so it is the guard that rejects
	// the break, not anything about how the input lexes.
	let (text, errors) = parsed!(plain, &plain_table, "a\nb");
	assert_eq!(text, "a\nb");
	assert_eq!(errors, 0, "without the guard the broken form is fine");

	// A carriage return counts too.
	let (_text, errors) = parsed!(guarded, &guarded_table, "a\rb");
	assert!(errors > 0, "a carriage return is a break as well");
}

#[test]
fn a_unicode_separator_trips_the_guard_because_the_grammar_declares_it_a_break() {
	// U+2028 (LINE SEPARATOR) sits in the gap. This grammar's breaking newline kind matches it,
	// so it is a break here and the guarded reading dies — the same answer trivia placement
	// gives, because both consult the one grammar-declared notion (the fix for A3).
	use pulsars_arrow::break_guard::guarded;

	let table = guarded::table();

	let (text, errors) = parsed!(guarded, &table, "a\u{2028}b");
	assert_eq!(text, "a\u{2028}b", "recovery stays lossless regardless");
	assert!(
		errors > 0,
		"U+2028 is in the grammar's breaking kind, so the guard treats it as a break"
	);
}
