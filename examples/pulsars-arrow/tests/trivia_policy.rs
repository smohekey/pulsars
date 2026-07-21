//! Where a run of trivia lands, under each [`TriviaPolicy`].
//!
//! The policy is only observable at a node boundary, so this uses the smallest grammar
//! that has one: `doc = item*`, `item = Ident`. Two items give exactly one boundary and
//! exactly one run to divide.
//!
//! Two independent choices decide ownership — the [`TriviaPolicy`] direction (which way an
//! *undivided* run goes), and whether the grammar declares a `breaking` trivia kind (which
//! divides a run wherever it falls). The `leading`/`trailing` languages here declare no
//! breaking kind; `leading_split`/`trailing_split` declare one. So the four run against two
//! inputs: one with a break and one without. The break-free input is what separates a
//! breaking grammar from a non-breaking one, since with no break there is nothing to divide.
//!
//! Every combination is lossless; that is asserted on every parse. What differs is ownership.

use pulsars_arrow::trivia::{leading, leading_split, trailing, trailing_split};
use pulsars_syntax::{Cursor, Language};

/// The tree as nested `[…]` with each node's text inline, so ownership of the run is
/// visible at a glance.
fn shape<L: Language>(cursor: &Cursor<L>) -> String {
	if cursor.is_token() {
		return cursor.text();
	}
	let inner: String = cursor.children().iter().map(shape).collect();
	format!("[{inner}]")
}

/// Parse under one policy, assert losslessness, and return the shape.
macro_rules! shaped {
	($module:ident, $source:expr) => {{
		let table = $module::table();
		let (tree, diagnostics) = pulsars_syntax::parse::<$module::Items, _, _>(
			&table,
			$source,
			$module::token_id,
			$module::rule_kind,
		);
		assert!(diagnostics.is_empty(), "unexpected diagnostics");
		assert_eq!(tree.text(), $source, "every policy is lossless");
		shape(&tree.cursor())
	}};
}

/// A run containing a line break — the case a breaking trivia kind exists for.
const BROKEN: &str = "one\n\ttwo";
/// A run with no break, so there is nothing to split on.
const SPACED: &str = "one  two";

#[test]
fn an_undivided_run_goes_the_way_the_direction_says() {
	// Without splitting, the whole run goes one way regardless of what is in it.
	assert_eq!(shaped!(leading, BROKEN), "[[one][\n\ttwo]]");
	assert_eq!(shaped!(trailing, BROKEN), "[[one\n\t][two]]");

	assert_eq!(shaped!(leading, SPACED), "[[one][  two]]");
	assert_eq!(shaped!(trailing, SPACED), "[[one  ][two]]");
}

#[test]
fn a_break_divides_the_run_whichever_direction_is_set() {
	// The break trails the closing node; the next line's indentation leads the following
	// one, so each keeps the whitespace that belongs to it.
	assert_eq!(shaped!(leading_split, BROKEN), "[[one\n][\ttwo]]");
	assert_eq!(shaped!(trailing_split, BROKEN), "[[one\n][\ttwo]]");
}

#[test]
fn with_no_break_the_direction_decides_again() {
	// The only case that tells the two splitting policies apart: nothing divides the run,
	// so it is undivided and falls to the direction. A same-line comment stays with what
	// it follows under `Trailing`, and goes to what comes next under `Leading`.
	assert_eq!(shaped!(leading_split, SPACED), "[[one][  two]]");
	assert_eq!(shaped!(trailing_split, SPACED), "[[one  ][two]]");
}

#[test]
fn a_breaking_kind_is_orthogonal_to_direction_not_a_third_direction() {
	// With no break in the run, declaring a breaking kind changes nothing at all.
	assert_eq!(shaped!(leading, SPACED), shaped!(leading_split, SPACED));
	assert_eq!(shaped!(trailing, SPACED), shaped!(trailing_split, SPACED));

	// With a break it moves both directions to the same division.
	assert_ne!(shaped!(leading, BROKEN), shaped!(leading_split, BROKEN));
	assert_ne!(shaped!(trailing, BROKEN), shaped!(trailing_split, BROKEN));
	assert_eq!(
		shaped!(leading_split, BROKEN),
		shaped!(trailing_split, BROKEN)
	);
}
