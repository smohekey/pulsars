//! End-to-end: source → lex → ids → PDA(`drive`) → `GreenSink` → green tree.
//!
//! Ties together the builder (grammar → table), the derived lexer, and the
//! single-pass green-tree sink, asserting the tree round-trips losslessly.
//! The `Calc` language here is hand-written — the shape the builder will
//! eventually generate.

use pulsars_syntax::{Language, Node, ParseTable, SyntaxKind, SyntaxTree};
use pulsars_syntax_builder::{
	named_regex, named_token, repeat, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
	TriviaPolicy,
};

// ── The language (lexer side: derived; tree side: hand-written) ──────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, pulsars_syntax::TokenKind)]
#[language(Calc)]
pub enum CalcToken {
	#[regex("[0-9]+")]
	Number,
	#[literal("+")]
	Plus,
	#[regex(r"[ \t\n]+")]
	#[trivia]
	Whitespace,
	#[eof]
	Eof,
	#[error]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalcSyntax {
	Sum,
	Repeat,
	Error,
}

impl SyntaxKind for CalcSyntax {
	type Language = Calc;

	fn error() -> Self {
		CalcSyntax::Error
	}

	fn name(&self) -> &'static str {
		match self {
			CalcSyntax::Sum => "Sum",
			CalcSyntax::Repeat => "Repeat",
			CalcSyntax::Error => "Error",
		}
	}
}

#[derive(Debug)]
pub struct Calc;

impl Language for Calc {
	type TokenKind = CalcToken;
	type SyntaxKind = CalcSyntax;
}

// ── Grammar → table, via the builder ─────────────────────────────────────────
//
// sum = Number (Plus Number)*  ; Whitespace is trivia (not in any production).
// Terminals order exact-literals first, then regex (discovery order within each):
// Plus = 0 (exact), Number = 1, Whitespace = 2 (regex). Rules: sum = 0, synthetic
// __rep = 1.

fn calc_table() -> ParseTable {
	calc_table_with(TriviaPolicy::default())
}

fn number() -> Terminal {
	terminal("Number", || named_regex("Number", "[0-9]+"))
}
fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
}
fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t\n]+"))
}
fn sum() -> Rule {
	rule("sum", |_me| {
		seq((&number(), repeat(seq((&plus(), &number())))))
	})
}

fn calc_table_with(policy: TriviaPolicy) -> ParseTable {
	Grammar::build((), |language| {
		language
			.name("calc")
			.root(sum())
			.trivia_policy(policy)
			.trivia(vec![whitespace()])
	})
	.expect("fully defined")
	.compile()
	.expect("LL(1)")
}

// Hand-written maps the builder will later generate.
fn token_id(kind: CalcToken) -> usize {
	match kind {
		CalcToken::Plus => 0,
		CalcToken::Number => 1,
		CalcToken::Whitespace => 2,
		CalcToken::Error => 3, // past the real terminals: lookup rejects it
		CalcToken::Eof => unreachable!("eof is never lexed"),
	}
}

fn rule_kind(rule: usize) -> CalcSyntax {
	match rule {
		0 => CalcSyntax::Sum,
		_ => CalcSyntax::Repeat,
	}
}

fn build(table: &ParseTable, input: &str) -> (SyntaxTree<Calc>, usize) {
	let (tree, diagnostics) = pulsars_syntax::parse::<Calc, _, _>(table, input, token_id, rule_kind);
	(tree, diagnostics.len())
}

fn parse(table: &ParseTable, input: &str) -> (String, usize) {
	let (tree, diagnostics) = build(table, input);
	(tree.text(), diagnostics)
}

#[test]
fn well_formed_input_round_trips_losslessly() {
	let table = calc_table();

	for input in ["12", "12+34", "12+34+56"] {
		let (text, errors) = parse(&table, input);
		assert_eq!(text, input, "round trip failed for {input:?}");
		assert_eq!(errors, 0, "unexpected diagnostics for {input:?}");
	}
}

#[test]
fn root_is_the_sum_node() {
	let table = calc_table();
	let (tree, _) = build(&table, "12+34");

	match tree.root() {
		Node::Syntax(syntax) => assert_eq!(syntax.kind(), CalcSyntax::Sum),
		Node::Token(_) => panic!("root should be a syntax node"),
	}
}

#[test]
fn trivia_round_trips_losslessly() {
	let table = calc_table();

	// Whitespace (spaces, tabs, newlines) is lexed and kept in the tree, so the
	// source reconstructs byte-for-byte despite the parser never seeing it.
	for input in ["12 + 34", "  12+34  ", "12\t+\t34", "1 + 2 + 3", "12 "] {
		let (text, errors) = parse(&table, input);
		assert_eq!(text, input, "trivia round trip failed for {input:?}");
		assert_eq!(errors, 0, "unexpected diagnostics for {input:?}");
	}
}

#[test]
fn both_trivia_policies_are_lossless() {
	// Different attachment, same lossless round trip.
	for policy in [TriviaPolicy::AllLeading, TriviaPolicy::NewlineAware] {
		let table = calc_table_with(policy);
		let (text, errors) = parse(&table, "1 + 2\n+ 3");
		assert_eq!(text, "1 + 2\n+ 3", "round trip failed for {policy:?}");
		assert_eq!(errors, 0);
	}
}

#[test]
fn synthetic_repeat_rules_are_flattened() {
	let table = calc_table();
	let (tree, _) = build(&table, "12+34+56");

	let Node::Syntax(root) = tree.root() else {
		panic!("root should be a syntax node");
	};
	assert_eq!(root.kind(), CalcSyntax::Sum);

	// The synthetic `Repeat` rule is transparent: its tokens inline into `sum`,
	// so `sum` has only token children (3 numbers + 2 pluses), no nested nodes.
	assert!(
		root.children().iter().all(|c| matches!(c, Node::Token(_))),
		"expected only token children, got a nested synthetic node"
	);
	assert_eq!(root.children().len(), 5);
}

#[test]
fn malformed_input_is_still_lossless_with_diagnostics() {
	let table = calc_table();

	// Doubled '+' — recovery kicks in, but every byte survives in the tree.
	let (text, errors) = parse(&table, "12++34");
	assert_eq!(text, "12++34");
	assert!(errors > 0, "expected a diagnostic for the stray '+'");
}
