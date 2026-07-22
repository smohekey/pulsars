//! The forking driver's greedy-optional prune, on a grammar built to trigger it.
//!
//! `;` is both a statement terminator and a standalone (empty) statement, so a `word`
//! statement's `opt(;)` conflicts with a fresh empty statement at every `;` — the `[[Semi], []]`
//! conflict with `Semi ∈ FOLLOW` the prune fires on. These tests pin the priority-0 winner:
//! `;` as a terminator, no empty statement.
//!
//! Note on performance, measured 2026-07-21: the prune is a **constant-factor** win on this
//! grammar (~2× at n≈800), *not* the "O(n³) → linear" the driver comment claims. The engine has
//! an O(n²) baseline even on a pure-LL(1) `doc = item*` (confirmed on the `items` and `json`
//! grammars), which dominates; this grammar's ambiguity adds a constant on top. So the winning
//! parse is the same with or without the prune — the prune only avoids exploring losing forks.
//! Reproducing the comment's order-changing blowup would need a more pathological grammar than
//! this. Slice 6 (make greediness grammar-declared) must keep the winner these tests pin.

use pulsars_arrow::greedy_opt::{self, GreedyOptSyntax};
use pulsars_syntax::{Cursor, SyntaxTree};

fn parse(source: &str) -> (SyntaxTree<greedy_opt::GreedyOpt>, usize) {
	let table = greedy_opt::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<greedy_opt::GreedyOpt, _, _>(
		&table,
		source,
		greedy_opt::token_id,
		greedy_opt::rule_kind,
	);
	(tree, diagnostics.len())
}

/// How many nodes of `kind` the tree holds.
fn count(cursor: &Cursor<greedy_opt::GreedyOpt>, kind: GreedyOptSyntax) -> usize {
	let here = usize::from(cursor.syntax_kind() == Some(kind));
	here
		+ cursor
			.children()
			.iter()
			.map(|c| count(c, kind))
			.sum::<usize>()
}

#[test]
fn a_semicolon_after_a_word_is_a_terminator_not_an_empty_statement() {
	let (tree, errors) = parse("w;w;w;");
	assert_eq!(tree.text(), "w;w;w;", "lossless");
	assert_eq!(errors, 0);

	let cursor = tree.cursor();
	assert_eq!(
		count(&cursor, GreedyOptSyntax::WordStmt),
		3,
		"three word statements, each consuming its own `;`"
	);
	assert_eq!(
		count(&cursor, GreedyOptSyntax::EmptyStmt),
		0,
		"the prune keeps `;` as a terminator, so no empty statement is read"
	);
}

#[test]
fn a_bare_semicolon_is_still_an_empty_statement() {
	// The empty-statement reading is not deleted outright — only the *ambiguous* `;` (right
	// after a word's optional terminator) is resolved to the terminator. A `;` with no word
	// before it is still an empty statement.
	let (tree, errors) = parse(";");
	assert_eq!(errors, 0);
	assert_eq!(count(&tree.cursor(), GreedyOptSyntax::EmptyStmt), 1);
	assert_eq!(count(&tree.cursor(), GreedyOptSyntax::WordStmt), 0);

	// `w;;` — the first `;` terminates the word statement (greedy), the second is a bare
	// empty statement.
	let (tree, errors) = parse("w;;");
	assert_eq!(errors, 0);
	assert_eq!(count(&tree.cursor(), GreedyOptSyntax::WordStmt), 1);
	assert_eq!(count(&tree.cursor(), GreedyOptSyntax::EmptyStmt), 1);
}

#[test]
fn the_greedy_winner_holds_at_scale() {
	// At scale the winner is unchanged: every `;` after a word is its terminator, no empty
	// statements. This does not assert a complexity class — see the module note; the engine's
	// O(n²) baseline dominates and the prune is only a constant-factor win here — but it pins
	// that the winning parse a grammar-declared-greediness change must preserve, at size.
	let n = 2000;
	let source = "w;".repeat(n);

	let (tree, errors) = parse(&source);
	assert_eq!(tree.text(), source, "lossless at scale");
	assert_eq!(errors, 0);
	assert_eq!(
		count(&tree.cursor(), GreedyOptSyntax::WordStmt),
		n,
		"every `;` is a terminator; no empty statements"
	);
	assert_eq!(count(&tree.cursor(), GreedyOptSyntax::EmptyStmt), 0);
}
