//! Declared greediness is *observable*: the same ambiguous shape (`doc = opt(W) W`) parses
//! differently under `opt` and `opt_greedy`. This is the semantic the grammar now owns — the engine
//! carries no heuristic of its own (A6 / slice 6).
//!
//! On a single word `w`, the optional's token is also the trailing `W`:
//! - **lazy** forks and the empty reading wins (skip the optional; the lone `w` is the trailing
//!   `W`) → no error;
//! - **greedy** commits the optional to the present `w`, leaving the trailing `W` unsatisfied, and
//!   there is no ε fallback → a parse error.
//!
//! On two words `w w`, both policies parse cleanly (optional = first `w`, trailing = second).

use pulsars_arrow::commit_lazy::CommitSyntax;
use pulsars_syntax::SyntaxTree;

fn parse_greedy(source: &str) -> (SyntaxTree<pulsars_arrow::commit_greedy::Commit>, usize) {
	let table = pulsars_arrow::commit_greedy::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<pulsars_arrow::commit_greedy::Commit, _, _>(
		&table,
		source,
		pulsars_arrow::commit_greedy::token_id,
		pulsars_arrow::commit_greedy::rule_kind,
	);
	(tree, diagnostics.len())
}

fn parse_lazy(source: &str) -> (SyntaxTree<pulsars_arrow::commit_lazy::Commit>, usize) {
	let table = pulsars_arrow::commit_lazy::table();
	let (tree, diagnostics) = pulsars_syntax::parse::<pulsars_arrow::commit_lazy::Commit, _, _>(
		&table,
		source,
		pulsars_arrow::commit_lazy::token_id,
		pulsars_arrow::commit_lazy::rule_kind,
	);
	(tree, diagnostics.len())
}

#[test]
fn a_lazy_optional_falls_back_to_epsilon() {
	// The lone `w` satisfies the trailing `W` via the empty reading of the optional.
	let (tree, errors) = parse_lazy("w");
	assert_eq!(tree.text(), "w", "lossless");
	assert_eq!(
		errors, 0,
		"lazy: the ε reading wins, so a single word parses"
	);
}

#[test]
fn a_greedy_optional_commits_with_no_epsilon_fallback() {
	// Greedy commits the optional to the present `w`; the trailing `W` is then missing and there
	// is no fallback — the author's declared commitment.
	let (tree, errors) = parse_greedy("w");
	assert_eq!(
		tree.text(),
		"w",
		"still lossless (recovery keeps the tree faithful)"
	);
	assert!(
		errors > 0,
		"greedy: committing the optional leaves the trailing word unsatisfied"
	);
}

#[test]
fn two_words_parse_under_both_policies() {
	let (tree, errors) = parse_greedy("w w");
	assert_eq!(tree.text(), "w w", "lossless");
	assert_eq!(
		errors, 0,
		"greedy: optional = first word, trailing = second"
	);

	let (tree, errors) = parse_lazy("w w");
	assert_eq!(tree.text(), "w w", "lossless");
	assert_eq!(errors, 0, "lazy: same winner");
}

#[test]
fn an_unexpanded_lazy_entry_rule_is_synthesized_around_recovery() {
	let (tree, errors) = parse_lazy("");
	assert_eq!(tree.text(), "", "lossless");
	assert_eq!(errors, 1);
	assert_eq!(tree.cursor().syntax_kind(), Some(CommitSyntax::Doc));
	assert!(tree.cursor().children().is_empty());

	let (tree, errors) = parse_lazy(")");
	assert_eq!(tree.text(), ")", "lossless");
	assert_eq!(errors, 2);
	assert_eq!(tree.cursor().syntax_kind(), Some(CommitSyntax::Doc));
	assert_eq!(
		tree.cursor().children()[0].syntax_kind(),
		Some(CommitSyntax::Error)
	);
}
