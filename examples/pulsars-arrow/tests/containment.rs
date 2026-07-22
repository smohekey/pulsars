//! Forking over two elements: a broken first element must not force a reading onto the
//! second, and the lexer the forking driver steps byte-by-byte must agree with the one
//! that lexes a whole token at a time.
//!
//! `start = e e` over the same `(a)` / `(a) => b` conflict as the crate's main grammar,
//! but with no Pratt rule in the way — so a fork happens at a plain alternation, and
//! there are two independent elements for an error to cascade between.
//!
//! Moved here from `crates/pulsars-syntax/tests/fork.rs` when `#[derive(TokenKind)]` was
//! removed: a `Language` now comes only from `build.rs`.

use pulsars_arrow::mini_seq::{self, MiniSyntax};
use pulsars_syntax::{Cache, Cursor, Node, Source, SyntaxTree, TokenKind, TokenReader};

fn parse(source: &str) -> (SyntaxTree<mini_seq::Mini>, usize) {
	let table = mini_seq::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<mini_seq::Mini, _, _>(
		&table,
		source,
		mini_seq::token_id,
		mini_seq::rule_kind,
	);
	(tree, diagnostics.len())
}

/// How many nodes of `kind` the tree holds.
fn count(cursor: &Cursor<mini_seq::Mini>, kind: MiniSyntax) -> usize {
	let here = usize::from(cursor.syntax_kind() == Some(kind));
	here
		+ cursor
			.children()
			.iter()
			.map(|c| count(c, kind))
			.sum::<usize>()
}

#[test]
fn two_elements_each_resolve_independently() {
	let (tree, errors) = parse("(a) => b (c)");

	assert_eq!(tree.text(), "(a) => b (c)");
	assert_eq!(errors, 0);
	// The first element is an arrow, the second a plain group — each decided on its own.
	assert_eq!(count(&tree.cursor(), MiniSyntax::Arrow), 1);
	assert_eq!(count(&tree.cursor(), MiniSyntax::Paren), 1);
}

#[test]
fn an_error_in_the_first_element_does_not_cascade_into_the_second() {
	// `()` is neither an arrow nor a parenthesised expression, so the first element is
	// broken. Containment means the *second* element is still read for what it is, rather
	// than the failed reading being forced onto the rest of the input.
	let (broken, broken_errors) = parse("() (c)");
	assert_eq!(broken.text(), "() (c)", "lossless regardless");

	assert_eq!(
		count(&broken.cursor(), MiniSyntax::Arrow),
		0,
		"no spurious arrow forced onto `(c)`"
	);
	assert_eq!(
		count(&broken.cursor(), MiniSyntax::Paren),
		2,
		"the repaired `()` and the intact `(c)` are both parens"
	);
	assert!(broken_errors > 0, "the broken element must be reported");

	// The same input with the first element fixed parses clean, so the diagnostics above
	// are attributable to `()` and not to anything the recovery did downstream.
	let (whole, whole_errors) = parse("(a) (c)");
	assert_eq!(whole_errors, 0);
	assert_eq!(
		count(&whole.cursor(), MiniSyntax::Paren),
		count(&broken.cursor(), MiniSyntax::Paren),
		"recovery yields the same element structure as a clean parse"
	);
}

#[test]
fn the_byte_stepped_lexer_agrees_with_the_token_reader() {
	// The forking driver reveals one byte at a time and re-lexes as it goes; the
	// `TokenReader` lexes a whole token per call. They must produce the same significant
	// token stream, or a fork would be deciding on a different input than a replay.
	let reader_ids = |source: &str| -> Vec<usize> {
		let src = Source::from(source);
		let mut reader = TokenReader::<mini_seq::Mini>::new(&src);
		let mut cache = Cache::<mini_seq::Mini>::new();
		let mut ids = Vec::new();
		while let Ok(Some(token)) = reader.next_in_mode(0, &mut cache) {
			if !token.kind().is_trivia() {
				ids.push(mini_seq::token_id(token.kind()));
			}
		}
		ids
	};

	for source in [
		"(hello) => world x",
		"(a) (b)",
		"(x)=>y z",
		"  spaced  out  ",
		"()",
		"",
	] {
		assert_eq!(
			pulsars_syntax::token_ids::<mini_seq::Mini, _>(source, 0, mini_seq::token_id),
			reader_ids(source),
			"byte-stepped DFA and TokenReader disagree on {source:?}"
		);
	}
}

#[test]
fn an_unambiguous_cell_still_yields_one_tree() {
	// Only `group` forks; `start` and the leaf rules are unambiguous. A forking table
	// must degrade to deterministic behaviour there rather than branching everywhere.
	let (tree, errors) = parse("(hello) => world x");

	assert_eq!(tree.text(), "(hello) => world x");
	assert_eq!(errors, 0);
	match tree.root() {
		Node::Syntax(syntax) => assert_eq!(syntax.kind(), MiniSyntax::Start),
		Node::Token(_) => panic!("root should be the start node"),
	}
}
