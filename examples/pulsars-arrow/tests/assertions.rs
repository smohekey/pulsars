//! Two zero-width lexical constructs, each generated from a grammar rather than
//! hand-written: the `adjacent()` guard and a contextual keyword.
//!
//! Both moved here from `crates/pulsars-syntax/tests` when `#[derive(TokenKind)]` was
//! removed — a `Language` now comes only from `build.rs`, so the crate's own tests can no
//! longer define one.

use pulsars_syntax::ParseTable;

/// Parse under one generated language, returning the text and the diagnostic count.
macro_rules! parsed {
	($module:path, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) = pulsars_syntax::parse::<lang::Adjacency, _, _>(
			table,
			$source,
			lang::token_id,
			lang::rule_kind,
		);
		(tree.text(), diagnostics.len())
	}};
}

#[test]
fn the_adjacency_guard_rejects_a_gap_the_token_stream_allows() {
	use pulsars_arrow::adjacency::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Adjacent colon: the guard holds on an empty gap.
	let (text, errors) = parsed!(guarded, &guarded_table, "a:b");
	assert_eq!(text, "a:b");
	assert_eq!(errors, 0, "the adjacent form should parse cleanly");

	// Spaced colon *with* the guard: the production dies at the non-empty gap. Recovery
	// still yields every byte, but with a diagnostic.
	let (text, errors) = parsed!(guarded, &guarded_table, "a :b");
	assert_eq!(text, "a :b", "recovery stays lossless");
	assert!(errors > 0, "a gap before the colon must fail the guard");

	// The identical input *without* the guard parses cleanly — so it is the guard that
	// rejects the gap, not anything about how the input lexes.
	let (text, errors) = parsed!(plain, &plain_table, "a :b");
	assert_eq!(text, "a :b");
	assert_eq!(errors, 0, "without the guard the spaced form is fine");
}

#[test]
fn a_contextual_keyword_is_accepted_where_an_identifier_is_expected() {
	use pulsars_arrow::contextual;

	let table = contextual::table();
	let parse = |source: &str| {
		let (tree, diagnostics) = pulsars_syntax::parse::<contextual::Contextual, _, _>(
			&table,
			source,
			contextual::token_id,
			contextual::rule_kind,
		);
		(tree.text(), diagnostics.len())
	};

	// `from` lexes as the keyword, but `let <word>` wants an identifier, so the parser
	// accepts it through the fallback and re-kinds the token.
	let (text, errors) = parse("let from");
	assert_eq!(text, "let from");
	assert_eq!(errors, 0, "`let from` is valid");

	// And it still works as itself in its own position.
	let (text, errors) = parse("from x");
	assert_eq!(text, "from x");
	assert_eq!(errors, 0, "`from x` is valid");
}
