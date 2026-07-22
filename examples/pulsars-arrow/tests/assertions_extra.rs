//! The two lookahead-set assertions: the negative lookahead `not_followed_by_one_of` (pure,
//! and composed with a break escape) and the two-token `not_when_followed_by`. Each is compared
//! against the same grammar without the guard, so a diagnostic is attributable to the guard
//! alone.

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
fn a_pure_negative_lookahead_dies_on_a_forbidden_next_token() {
	use pulsars_arrow::follow_gated::{plain, pure};

	let pure_table = pure::table();
	let plain_table = plain::table();

	// Next token is an ordinary word, not the forbidden `!`: the guard holds.
	let (text, errors) = parse_with!(pure, FollowGated, &pure_table, "a b");
	assert_eq!(text, "a b");
	assert_eq!(
		errors, 0,
		"a non-forbidden lookahead leaves the guard holding"
	);

	// Next token *is* the forbidden `!`: the guard dies.
	let (text, errors) = parse_with!(pure, FollowGated, &pure_table, "a!b");
	assert_eq!(text, "a!b", "recovery stays lossless");
	assert!(errors > 0, "a forbidden lookahead fails the guard");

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
fn the_break_escape_is_now_opt_in_composition_not_fused() {
	// A1 decoupled. The *pure* negative lookahead dies even when a break precedes the forbidden
	// token — the escape is no longer fused in. The *escaped* form, which composes
	// `any([not(token_in(0, [!])), break_before()])`, lets the same break save the reading.
	use pulsars_arrow::follow_gated::{escaped, pure};

	let pure_table = pure::table();
	let escaped_table = escaped::table();

	// Pure: a break before `!` does *not* rescue the reading.
	let (text, errors) = parse_with!(pure, FollowGated, &pure_table, "a\n!b");
	assert_eq!(text, "a\n!b", "recovery stays lossless");
	assert!(errors > 0, "the pure lookahead has no break escape");

	// Escaped: the composed break escape rescues the identical input.
	let (text, errors) = parse_with!(escaped, FollowGated, &escaped_table, "a\n!b");
	assert_eq!(text, "a\n!b");
	assert_eq!(
		errors, 0,
		"the composed break escape lets the reading survive"
	);

	// And the escaped form still dies on the *same-line* forbidden token (no break to escape on).
	let (text, errors) = parse_with!(escaped, FollowGated, &escaped_table, "a!b");
	assert_eq!(text, "a!b");
	assert!(
		errors > 0,
		"with no break the escaped guard still forbids `!`"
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
