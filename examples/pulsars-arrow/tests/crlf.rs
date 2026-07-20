//! A `\r\n` break whose halves are lexed as two separate tokens.
//!
//! A line comment that stops before `\n` swallows the `\r` on a CRLF file, so the break
//! straddles the comment token and the whitespace token that follows it. `SplitAtNewline`
//! divides a run at the first break, and it must treat `\r\n` as one — dividing between
//! the two halves leaves a stray `\r` trailing one node and a `\n` leading the next.

use pulsars_arrow::crlf;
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

fn parse(source: &str) -> (String, String, usize) {
	let table = crlf::table();
	let (tree, diagnostics) =
		pulsars_syntax::parse::<crlf::Crlf, _, _>(&table, source, crlf::token_id, crlf::rule_kind);
	(tree.text(), shape(&tree.cursor()), diagnostics.len())
}

#[test]
fn a_crlf_lexed_as_two_tokens_stays_one_break() {
	let source = "one //note\r\n\ttwo";
	let (text, shape, diagnostics) = parse(source);

	assert_eq!(text, source, "lossless");
	assert_eq!(diagnostics, 0);
	// The whole `\r\n` trails the first item; only the indentation leads the second.
	// Splitting between the halves gave `[[one //note\r][\n\ttwo]]`.
	assert_eq!(shape, "[[one //note\r\n][\ttwo]]");
}

#[test]
fn a_crlf_inside_one_token_is_unaffected() {
	// The ordinary case, where the whitespace token holds both halves — the seam-crossing
	// fix must not disturb it.
	let source = "one\r\n\ttwo";
	let (text, shape, diagnostics) = parse(source);

	assert_eq!(text, source, "lossless");
	assert_eq!(diagnostics, 0);
	assert_eq!(shape, "[[one\r\n][\ttwo]]");
}

#[test]
fn a_bare_cr_still_counts_as_a_break() {
	// `\r` alone is a break, and the seam-crossing fix must not require an `\n` to follow.
	// The break comes from whitespace here rather than after a comment: `//[^\n]*` runs to
	// end of *line*, so with no `\n` in the input it would swallow the rest of the file.
	let source = "one\r\ttwo";
	let (text, shape, diagnostics) = parse(source);

	assert_eq!(text, source, "lossless");
	assert_eq!(diagnostics, 0);
	assert_eq!(shape, "[[one\r][\ttwo]]");
}
