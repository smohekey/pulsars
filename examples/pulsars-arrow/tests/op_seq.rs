//! A pratt operator whose symbol is an arbitrary token sequence (A9): `infix_seq(At, [Hash,
//! Bang], …)` — the operator is `@ # !`, three *different* tokens. The old `infix_rep` could
//! only repeat one token (plus an optional trailing), so a mixed sequence like this was
//! inexpressible; this is the first coverage of the generalized form.

fn parse(source: &str) -> (String, usize) {
	let table = pulsars_arrow::op_seq::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<pulsars_arrow::op_seq::OpSeq, _, _>(
		&table,
		source,
		pulsars_arrow::op_seq::token_id,
		pulsars_arrow::op_seq::rule_kind,
	);
	(tree.text().to_string(), diagnostics.len())
}

#[test]
fn an_operator_is_a_sequence_of_distinct_tokens() {
	// The full sequence `@ # !` between operands: the operator binds.
	let (text, errors) = parse("a @#! b");
	assert_eq!(text, "a @#! b");
	assert_eq!(
		errors, 0,
		"`@#!` is the operator, rebuilt from three tokens"
	);

	// A prefix of the sequence is not the operator — `@#` (missing `!`) fails to bind.
	let (_text, errors) = parse("a @# b");
	assert!(errors > 0, "a partial sequence is not the operator");

	// Order matters — `@!#` is not `@#!`.
	let (_text, errors) = parse("a @!# b");
	assert!(errors > 0, "the tail tokens must appear in order");

	// Each piece stays its own token, so spacing between them is trivia, not part of the token.
	let (text, errors) = parse("a @ # ! b");
	assert_eq!(text, "a @ # ! b");
	assert_eq!(
		errors, 0,
		"the sequence tolerates trivia between its tokens"
	);
}
