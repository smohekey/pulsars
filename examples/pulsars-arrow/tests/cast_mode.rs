//! The A7 fix: FOLLOW-seeding for a `Cast`/`Tail` led uses the tail rule's *actual* lexer mode,
//! not a hardcoded mode 0.
//!
//! This grammar pins the whole pratt to a non-default mode `"type"`, with every token only in
//! that mode (see `build.rs` `cast_mode`). The cast tail (`type_ref = Word (< Word >)?`) reduces
//! by lexing its lookahead in `"type"`. Before the fix, the seeding gated on `m.contains(&0)`, so
//! `+` — which lives in `"type"`, not mode 0 — was dropped from FOLLOW(type_ref); the nullable
//! `(< Word >)?` then could not reduce before it, and `x as t + y` failed (measured: 2 errors).
//! Deriving the tail's mode instead (its pinned mode, else the pratt rule's) seeds `+`, and it
//! parses. The mode-0 case is unaffected — see `tests/cast_follow.rs`.

fn parse(source: &str) -> (String, usize) {
	let table = pulsars_arrow::cast_mode::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<pulsars_arrow::cast_mode::CastMode, _, _>(
		&table,
		source,
		pulsars_arrow::cast_mode::token_id,
		pulsars_arrow::cast_mode::rule_kind,
	);
	(tree.text().to_string(), diagnostics.len())
}

#[test]
fn a_mode_pinned_cast_tail_reduces_before_a_following_operator() {
	// The bare cast, entirely in `"type"` mode.
	let (text, errors) = parse("x as t");
	assert_eq!(text, "x as t");
	assert_eq!(errors, 0, "a bare cast in a pinned mode");

	// The empty reduction of the tail's `(< Word >)?` before `+`. This is the case the mode-0
	// seeding gate broke: `+` is in `"type"`, not mode 0, so it was dropped from FOLLOW.
	let (text, errors) = parse("x as t + y");
	assert_eq!(text, "x as t + y");
	assert_eq!(
		errors, 0,
		"the tail reduces before `+`, seeded by the tail's mode not mode 0"
	);

	// The suffix present (consumed, not an empty reduction) has always worked, since it does not
	// depend on the seeding — a control that the grammar itself is sound.
	let (text, errors) = parse("x as t<u> + y");
	assert_eq!(text, "x as t<u> + y");
	assert_eq!(errors, 0);
}
