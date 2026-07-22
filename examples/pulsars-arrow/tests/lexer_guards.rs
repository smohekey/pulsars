//! Two lexer-level guards, exercised for the first time: a start-anchored token
//! (`anchored_start`, matching only at byte offset 0) and a bounded byte lookahead
//! (`not_followed_by`, vetoing a match on the following byte). Each is compared against the
//! same grammar without the guard.

use pulsars_syntax::ParseTable;

macro_rules! parse_with {
	($module:path, $marker:ident, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) =
			pulsars_syntax::parse::<lang::$marker, _, _>(table, $source, lang::token_id, lang::rule_kind);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn a_start_anchored_token_matches_only_at_offset_zero() {
	use pulsars_arrow::start_anchor::{anchored, plain};

	let anchored_table = anchored::table();
	let plain_table = plain::table();

	// At the very start, the anchored `#` matches.
	let (text, errors) = parse_with!(anchored, StartAnchor, &anchored_table, "#a");
	assert_eq!(text, "#a");
	assert_eq!(errors, 0, "at offset 0 the anchored token matches");

	// Preceded by trivia, the offset is no longer 0, so the anchored token is vetoed and the
	// stray `#` cannot be lexed.
	let (text, errors) = parse_with!(anchored, StartAnchor, &anchored_table, " #a");
	assert_eq!(text, " #a", "recovery stays lossless");
	assert!(
		errors > 0,
		"leading trivia advances the offset and vetoes the anchor"
	);

	// Without the anchor, the identical `#` at a non-zero offset lexes fine — so it is the
	// anchor that vetoes it.
	let (text, errors) = parse_with!(plain, StartAnchor, &plain_table, " #a");
	assert_eq!(text, " #a");
	assert_eq!(errors, 0, "without the anchor the token matches anywhere");

	// The token is optional, so input without it parses too.
	let (text, errors) = parse_with!(anchored, StartAnchor, &anchored_table, "a");
	assert_eq!(text, "a");
	assert_eq!(errors, 0, "the anchored token is optional");
}

#[test]
fn a_bounded_lookahead_vetoes_a_match_on_the_following_byte() {
	use pulsars_arrow::byte_ahead::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Not followed by a digit: `?.` matches as one token, and a word follows.
	let (text, errors) = parse_with!(guarded, ByteAhead, &guarded_table, "?.x");
	assert_eq!(text, "?.x");
	assert_eq!(
		errors, 0,
		"`?.` followed by a letter lexes as the two-char token"
	);

	// Followed by a digit: the `?.` match is vetoed, so `?` and `.5` lex separately.
	let (text, errors) = parse_with!(guarded, ByteAhead, &guarded_table, "?.5");
	assert_eq!(text, "?.5");
	assert_eq!(
		errors, 0,
		"the digit vetoes `?.`, so `?` then `.5` lex instead"
	);

	// Without the veto, `?.` swallows the `?.` and the stray `5` cannot be lexed — so it is
	// the bounded lookahead that splits the two.
	let (text, errors) = parse_with!(plain, ByteAhead, &plain_table, "?.5");
	assert_eq!(text, "?.5", "recovery stays lossless");
	assert!(
		errors > 0,
		"without the veto `?.` matches and the digit is stranded"
	);
}
