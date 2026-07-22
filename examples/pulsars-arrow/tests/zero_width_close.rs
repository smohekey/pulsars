//! A node that closes without having spanned any source must not take trailing trivia.
//!
//! The grammar is `root = maybe item`, `maybe = Marker?`, `item = Word`, under
//! [`TriviaPolicy::Trailing`]. When the `Marker` is absent, `maybe` opens and closes at the
//! same byte — it matched nothing. If the close still ran the trailing-trivia placement, the
//! run sitting at that boundary (the leading whitespace of the *first* token) would be handed
//! to `maybe`, so an absent construct would come out with a non-zero width and would own
//! trivia that belongs to what follows it.
//!
//! Everything here is lossless either way; what the test pins is *ownership*.

use pulsars_arrow::nullable::{rule_kind, table, token_id, Nullable};
use pulsars_syntax::{Cursor, Language};

/// The tree as nested `[…]` with each node's text inline, so ownership is visible at a glance.
fn shape<L: Language>(cursor: &Cursor<L>) -> String {
	if cursor.is_token() {
		return cursor.text();
	}
	let inner: String = cursor.children().iter().map(shape).collect();
	format!("[{inner}]")
}

/// Parse, assert losslessness, and return the root cursor's shape plus the first child's span.
fn parsed(source: &str) -> (String, (usize, usize)) {
	let table = table();
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Nullable, _, _>(&table, source, token_id, rule_kind);
	assert!(
		diagnostics.is_empty(),
		"unexpected diagnostics for {source:?}"
	);
	assert_eq!(tree.text(), source, "the tree must stay lossless");

	let cursor = tree.cursor();
	let maybe = cursor
		.children()
		.into_iter()
		.next()
		.expect("root has children");
	(shape(&cursor), maybe.span())
}

#[test]
fn an_absent_alternative_stays_zero_width() {
	// `maybe` matched nothing, so it must be empty and the run must lead `item`.
	let (shape, span) = parsed("  a");
	assert_eq!(shape, "[[][  a]]");
	assert_eq!(span, (0, 0), "a node that matched nothing has no width");
}

#[test]
fn a_node_that_did_span_source_still_takes_its_trailing_run() {
	// The control: with the `Marker` present, `maybe` spans it and the trailing policy
	// applies as usual. This is what the zero-width guard must not disturb.
	let (shape, span) = parsed("# a");
	assert_eq!(shape, "[[# ][a]]");
	assert_eq!(span, (0, 2), "the marker and the run it trails");
}

#[test]
fn a_retroactively_opened_node_still_takes_its_trailing_run() {
	// A Pratt product node opens at a checkpoint *before* the operand it encloses, so its
	// open event replays at the offset where it closes. The zero-width guard must not read
	// that as "matched nothing": `binary` spans `a+b` and owns the space after it.
	use pulsars_arrow::pratt_trailing as p;

	let table = p::table();
	let source = "a+b ;";
	let (tree, diagnostics) =
		pulsars_syntax::parse::<p::Pratttrailing, _, _>(&table, source, p::token_id, p::rule_kind);
	assert!(diagnostics.is_empty(), "unexpected diagnostics");
	assert_eq!(tree.text(), source, "the tree must stay lossless");

	let cursor = tree.cursor();
	let binary = cursor
		.children()
		.into_iter()
		.next()
		.expect("doc has children");
	assert_eq!(
		binary.text(),
		"a+b ",
		"the product node takes its trailing run"
	);
}
