//! Two things trivia placement must get right: what counts as a break, and where a
//! diagnostic points.
//!
//! What counts as a break is entirely the grammar's: `unicode_breaks` declares a breaking
//! trivia kind whose alphabet includes U+2028 and U+2029 as well as LF and CR, so a run
//! divides on any of them. The engine holds no definition of its own to fall out of step
//! with the grammar's.
//!
//! Separately, placing trailing trivia advances the builder's placement cursor. A
//! diagnostic replayed after a close would then point past that trivia — and across a
//! break, onto the next line — even though the parser had not moved.

use pulsars_arrow::{crlf, unicode_breaks};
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
fn unicode_line_separators_split_a_run() {
	let table = unicode_breaks::table();

	for (source, expected) in [
		("one\u{2028}\ttwo", "[[one\u{2028}][\ttwo]]"),
		("one\u{2029}\ttwo", "[[one\u{2029}][\ttwo]]"),
		// LF still behaves the same, so widening the set changed nothing else.
		("one\n\ttwo", "[[one\n][\ttwo]]"),
	] {
		let (tree, diagnostics) = pulsars_syntax::parse::<unicode_breaks::Unicodebreaks, _, _>(
			&table,
			source,
			unicode_breaks::token_id,
			unicode_breaks::rule_kind,
		);
		assert_eq!(tree.text(), source, "lossless");
		assert!(diagnostics.is_empty());
		assert_eq!(
			shape(&tree.cursor()),
			expected,
			"U+2028/U+2029 are line terminators and must divide a run"
		);
	}
}

#[test]
fn placing_trailing_trivia_does_not_move_a_diagnostic() {
	// `!` is in no production, so recovery wraps it and reports at its offset. The two
	// spaces after it are trailing trivia placed by the following close — which must not
	// drag the diagnostic along with them.
	let table = crlf::table();
	let source = "one !  two";
	let (_, diagnostics) =
		pulsars_syntax::parse::<crlf::Crlf, _, _>(&table, source, crlf::token_id, crlf::rule_kind);

	assert!(!diagnostics.is_empty(), "`!` should be reported");
	assert_eq!(
		diagnostics[0].offset, 5,
		"the diagnostic points just past `!`, not past the trivia placed after it"
	);
}
