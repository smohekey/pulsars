//! A pratt `cast` led whose tail is a rule with a nullable suffix — the first coverage of the
//! `LedForm::Tail` FOLLOW-seeding path (A7).
//!
//! `expr = pratt(word, [ infix(+, …), cast(as, type_ref, …) ])`, `type_ref = Word (< Word >)?`.
//! After `x as T`, the trailing `(< Word >)?` must reduce on the following `+` so the climb can
//! continue. `+` only reaches FOLLOW(type_ref) through the Tail-led seeding (a Pratt led is not a
//! production, so the normal FOLLOW loop never propagates it), so `x as T + y` parses *only*
//! because of that seeding — remove it and this test fails.
//!
//! This grammar is mode-0 only, where the seeding's `m.contains(&0)` mode gate is trivially
//! true; the mode-crossing leak it hardcodes needs a mode-pinned tail rule, the next step.

fn parse(source: &str) -> (String, usize) {
	let table = pulsars_arrow::cast_follow::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<pulsars_arrow::cast_follow::CastFollow, _, _>(
		&table,
		source,
		pulsars_arrow::cast_follow::token_id,
		pulsars_arrow::cast_follow::rule_kind,
	);
	(tree.text().to_string(), diagnostics.len())
}

#[test]
fn a_cast_tail_reduces_before_a_following_operator() {
	// The bare cast: the nullable suffix is absent, and the whole expression ends.
	let (text, errors) = parse("x as t");
	assert_eq!(text, "x as t");
	assert_eq!(errors, 0, "`x as t` is a bare cast");

	// The tail reduces before `+` — only possible because `+` is seeded into FOLLOW(type_ref).
	let (text, errors) = parse("x as t + y");
	assert_eq!(text, "x as t + y");
	assert_eq!(
		errors, 0,
		"the cast tail reduces so the climb continues to `+`"
	);

	// The nullable suffix present, then still reducing before `+`.
	let (text, errors) = parse("x as t<u> + y");
	assert_eq!(text, "x as t<u> + y");
	assert_eq!(
		errors, 0,
		"the tail's `<u>` is consumed, then it reduces before `+`"
	);
}
