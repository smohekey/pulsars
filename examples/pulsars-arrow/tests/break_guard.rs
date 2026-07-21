//! The plain zero-width break guard (`no_line_terminator`), exercised for the first time.
//!
//! `root = word (no_line_terminator())? word`. With the guard, a line break in the gap kills
//! the reading; without it the identical input parses. Comparing the two attributes the
//! failure to the guard rather than to anything in the token stream — the same technique the
//! adjacency test uses.
//!
//! One case here pins a **known defect (A3)**: the engine decides "did a break precede this?"
//! by scanning only for `\n`/`\r` (`driver.rs`), while the trivia splitter also counts the
//! Unicode LINE/PARAGRAPH separators. So a U+2028 in the gap does *not* trip the guard today.
//! The assertion below records that contradiction on purpose; the slice that unifies the
//! engine's notion of a break flips it.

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
fn a_unicode_separator_does_not_trip_the_guard_today() {
	// PINNED DEFECT (A3). U+2028 (LINE SEPARATOR) sits in the gap. The trivia splitter treats
	// it as a break, but the guard's break test scans only for `\n`/`\r`, so the guarded
	// reading *survives* — the engine contradicts itself about what a break is.
	//
	// This asserts today's wrong answer so the fix is a visible one-line flip here: when the
	// engine's notion of a break is unified, `errors` becomes `> 0` and this test's name and
	// body change to say so.
	use pulsars_arrow::break_guard::guarded;

	let table = guarded::table();

	let (text, errors) = parsed!(guarded, &table, "a\u{2028}b");
	assert_eq!(text, "a\u{2028}b", "recovery stays lossless regardless");
	assert_eq!(
		errors, 0,
		"A3: U+2028 is not counted as a break by the guard today, so the reading survives"
	);
}
