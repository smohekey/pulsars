//! A `\r\n` break whose halves land in two separate tokens.
//!
//! A line comment that stops before `\n` swallows the `\r` on a CRLF file, so the `\r` rides
//! inside the comment token and only the `\n` is the breaking newline token. Because a run
//! divides *up to and including* the first breaking token, both halves trail the preceding
//! node together — the comment (with its `\r`) and the newline — with no need to reunite the
//! `\r\n` or divide any token. (The old byte-level split had to repair this seam; the
//! grammar-declared breaking kind dissolves it.)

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
	// The comment (carrying the `\r`) and the newline both trail the first item — they fall on
	// or before the first breaking token — so only the indentation leads the second.
	assert_eq!(shape, "[[one //note\r\n][\ttwo]]");
}

#[test]
fn a_crlf_inside_one_token_is_unaffected() {
	// The ordinary case, where a single breaking newline token holds both halves.
	let source = "one\r\n\ttwo";
	let (text, shape, diagnostics) = parse(source);

	assert_eq!(text, source, "lossless");
	assert_eq!(diagnostics, 0);
	assert_eq!(shape, "[[one\r\n][\ttwo]]");
}

#[test]
fn a_bare_cr_still_counts_as_a_break() {
	// `\r` alone is a break: the grammar's breaking kind matches `[\r\n]+`, so a lone `\r`
	// is a breaking token and needs no `\n` to follow. The break comes from a bare newline
	// here rather than after a comment: `//[^\n]*` runs to end of *line*, so with no `\n` in
	// the input it would swallow the rest of the file.
	let source = "one\r\ttwo";
	let (text, shape, diagnostics) = parse(source);

	assert_eq!(text, source, "lossless");
	assert_eq!(diagnostics, 0);
	assert_eq!(shape, "[[one\r][\ttwo]]");
}
