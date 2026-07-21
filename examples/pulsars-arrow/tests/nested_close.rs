//! A trivia run divided by one close, seen again by its ancestors.
//!
//! `doc = outer item*` with `outer = inner = Word` puts two closes at the same point. When a
//! breaking token divides the run, the innermost close takes everything up to and including
//! it and deliberately leaves the remainder for the *next* node — so an ancestor closing at
//! the same boundary must not drain it.
//!
//! It did: for `one\n\ttwo` the tab landed inside `outer` rather than leading the following
//! item, because the ancestor's close saw a run with no breaking token left in it and took
//! the whole thing under the `Trailing` fallback.

use pulsars_arrow::nested;
use pulsars_syntax::{Cursor, Language};

fn shape<L: Language>(cursor: &Cursor<L>) -> String {
	if cursor.is_token() {
		return cursor.text();
	}
	format!(
		"[{}]",
		cursor.children().iter().map(shape).collect::<String>()
	)
}

#[test]
fn an_ancestor_close_leaves_the_divided_remainder_alone() {
	let table = nested::table();
	let source = "one\n\ttwo";
	let (tree, diagnostics) = pulsars_syntax::parse::<nested::Nested, _, _>(
		&table,
		source,
		nested::token_id,
		nested::rule_kind,
	);

	assert_eq!(tree.text(), source, "lossless");
	assert!(diagnostics.is_empty());

	// `one\n` closes out the inner nodes; the indentation leads the following item.
	// Previously the tab was drained into `outer`, giving `[[[one\n]\t][two]]`.
	assert_eq!(shape(&tree.cursor()), "[[[one\n]][\ttwo]]");
}

#[test]
fn a_run_with_no_break_still_reaches_the_innermost_close() {
	// The guard must only suppress *re-processing*, not the first division at a boundary.
	// Under `Trailing` a run with no break is taken whole by the first close.
	let table = nested::table();
	let source = "one  two";
	let (tree, diagnostics) = pulsars_syntax::parse::<nested::Nested, _, _>(
		&table,
		source,
		nested::token_id,
		nested::rule_kind,
	);

	assert_eq!(tree.text(), source, "lossless");
	assert!(diagnostics.is_empty());
	assert_eq!(shape(&tree.cursor()), "[[[one  ]][two]]");
}
