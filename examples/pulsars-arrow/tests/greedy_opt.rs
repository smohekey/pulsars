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
use pulsars_syntax::{Cursor, Node, SyntaxTree};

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

fn direct_syntax_kinds(cursor: &Cursor<greedy_opt::GreedyOpt>) -> Vec<Option<GreedyOptSyntax>> {
	cursor.children().iter().map(Cursor::syntax_kind).collect()
}

fn content_id(tree: &SyntaxTree<greedy_opt::GreedyOpt>) -> String {
	let Node::Syntax(root) = tree.root() else {
		panic!("a parsed document root must be a syntax node")
	};
	root.content_id().to_string()
}

#[test]
fn recovery_keeps_the_doc_root_and_all_input() {
	let (tree, errors) = parse(")");
	assert_eq!(tree.text(), ")", "lossless");
	assert_eq!(errors, 1);
	assert_eq!(tree.cursor().syntax_kind(), Some(GreedyOptSyntax::Doc));
	assert_eq!(
		direct_syntax_kinds(&tree.cursor()),
		vec![Some(GreedyOptSyntax::Error)]
	);

	let (tree, errors) = parse(")w;");
	assert_eq!(tree.text(), ")w;", "lossless");
	assert_eq!(errors, 1);
	assert_eq!(tree.cursor().syntax_kind(), Some(GreedyOptSyntax::Doc));
	assert_eq!(
		direct_syntax_kinds(&tree.cursor()),
		vec![Some(GreedyOptSyntax::Error), Some(GreedyOptSyntax::Stmt),]
	);

	let (tree, errors) = parse("w;)");
	assert_eq!(tree.text(), "w;)", "lossless");
	assert_eq!(errors, 1);
	assert_eq!(tree.cursor().syntax_kind(), Some(GreedyOptSyntax::Doc));
	assert_eq!(
		direct_syntax_kinds(&tree.cursor()),
		vec![Some(GreedyOptSyntax::Stmt), Some(GreedyOptSyntax::Error),]
	);
}

#[test]
fn deep_leading_recovery_stays_inside_the_doc_root() {
	let (tree, errors) = parse("))*w;");
	assert_eq!(tree.text(), "))*w;", "lossless");
	assert_eq!(errors, 3);
	assert_eq!(tree.cursor().syntax_kind(), Some(GreedyOptSyntax::Doc));
	assert_eq!(
		direct_syntax_kinds(&tree.cursor()),
		vec![
			Some(GreedyOptSyntax::Error),
			Some(GreedyOptSyntax::Error),
			Some(GreedyOptSyntax::Error),
			Some(GreedyOptSyntax::Stmt),
		]
	);
}

#[test]
fn fragment_recovery_keeps_the_requested_rule_root() {
	let table = greedy_opt::table();
	let (fragment, diagnostics) = pulsars_syntax::parse_fragment::<greedy_opt::GreedyOpt, _, _>(
		&table,
		")w;",
		table.start(),
		greedy_opt::token_id,
		greedy_opt::rule_kind,
	);
	let cursor = Cursor::root(fragment);

	assert_eq!(cursor.text(), ")w;", "lossless");
	assert_eq!(diagnostics.len(), 1);
	assert_eq!(cursor.syntax_kind(), Some(GreedyOptSyntax::Doc));
	assert_eq!(
		direct_syntax_kinds(&cursor),
		vec![Some(GreedyOptSyntax::Error), Some(GreedyOptSyntax::Stmt),]
	);
}

#[test]
fn valid_and_empty_content_identities_are_unchanged() {
	let (empty, errors) = parse("");
	assert_eq!(errors, 0);
	assert_eq!(
		content_id(&empty),
		"38feec593a3f7471d57f910794b22d235579ea69f9673d8d9436932889239a2b"
	);

	let (valid, errors) = parse("w;");
	assert_eq!(errors, 0);
	assert_eq!(
		content_id(&valid),
		"fac59768dd37047d061ea8ae5931085377e75c5297ce0805013813ad3bb9292a"
	);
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
