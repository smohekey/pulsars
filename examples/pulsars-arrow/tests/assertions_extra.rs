//! The two lookahead-set assertions, exercised for the first time: the follow-gated
//! `not_followed_by_one_of` and the two-token `not_followed_after`. Each is compared against
//! the same grammar without the guard, so a diagnostic is attributable to the guard alone.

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
fn a_follow_gated_assertion_dies_on_a_forbidden_next_token() {
	use pulsars_arrow::follow_gated::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Next token is an ordinary word, not the forbidden `!`: the guard holds.
	let (text, errors) = parse_with!(guarded, FollowGated, &guarded_table, "a b");
	assert_eq!(text, "a b");
	assert_eq!(
		errors, 0,
		"a non-forbidden lookahead leaves the guard holding"
	);

	// Next token *is* the forbidden `!`, on the same line: the guard dies.
	let (text, errors) = parse_with!(guarded, FollowGated, &guarded_table, "a!b");
	assert_eq!(text, "a!b", "recovery stays lossless");
	assert!(
		errors > 0,
		"a forbidden lookahead on the same line fails the guard"
	);

	// The identical `!` reachable without the guard parses cleanly — so the guard is what
	// rejects it.
	let (text, errors) = parse_with!(plain, FollowGated, &plain_table, "a!b");
	assert_eq!(text, "a!b");
	assert_eq!(
		errors, 0,
		"without the guard the forbidden token is accepted"
	);
}

#[test]
fn a_line_break_is_the_follow_gated_escape_hatch() {
	// PINNED BEHAVIOUR (A1). The follow-gated guard fuses the negative lookahead with a
	// line-break escape: a break before the forbidden token makes the guard hold anyway. This
	// records that fused behaviour; the slice that decouples the escape from the lookahead
	// changes it.
	use pulsars_arrow::follow_gated::guarded;

	let table = guarded::table();

	// `!` is forbidden, but a newline precedes it, so the guard holds and the `!b` tail parses.
	let (text, errors) = parse_with!(guarded, FollowGated, &table, "a\n!b");
	assert_eq!(text, "a\n!b");
	assert_eq!(
		errors, 0,
		"A1: a break before the forbidden token is the escape hatch"
	);
}

#[test]
fn a_two_token_assertion_dies_only_on_trigger_then_forbidden() {
	use pulsars_arrow::two_token::{guarded, plain};

	let guarded_table = guarded::table();
	let plain_table = plain::table();

	// Trigger `kw` followed by the forbidden `(`: the guard dies.
	let (text, errors) = parse_with!(guarded, TwoToken, &guarded_table, "kw()");
	assert_eq!(text, "kw()", "recovery stays lossless");
	assert!(
		errors > 0,
		"`kw` then `(` is exactly the forbidden two-token shape"
	);

	// The same `kw ( )` parses cleanly without the guard — so the guard is what rejects it.
	let (text, errors) = parse_with!(plain, TwoToken, &plain_table, "kw()");
	assert_eq!(text, "kw()");
	assert_eq!(errors, 0, "without the guard `kw (` is accepted");

	// Trigger `kw`, but the next token is a word, not the forbidden `(`: the guard holds.
	let (text, errors) = parse_with!(guarded, TwoToken, &guarded_table, "kw x");
	assert_eq!(text, "kw x");
	assert_eq!(errors, 0, "`kw` then a non-forbidden token is fine");

	// Not the trigger at all: the guard always holds, whatever follows.
	let (text, errors) = parse_with!(guarded, TwoToken, &guarded_table, "w");
	assert_eq!(text, "w");
	assert_eq!(
		errors, 0,
		"a non-trigger current token leaves the guard holding"
	);
}
