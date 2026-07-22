//! Parsing JSON with the generated front-end: losslessness, structure, and recovery.
//!
//! This is the first test in the repo that runs the *code generator's own output*.
//! Everything under test here — the lexer DFA, the parse table, the kind enums, the
//! `token_id`/`rule_kind` maps — was emitted by `build.rs`, not written by hand.

use pulsars_json::{rule_kind, table, token_id, Json, JsonSyntax};
use pulsars_syntax::{Node, ParseTable, SyntaxTree};

fn parse(table: &ParseTable, source: &str) -> (SyntaxTree<Json>, usize) {
	let (tree, diagnostics) = pulsars_syntax::parse::<Json, _, _>(table, source, token_id, rule_kind);
	(tree, diagnostics.len())
}

#[test]
fn well_formed_json_round_trips_byte_for_byte() {
	let table = table();

	// Losslessness is the property everything else rests on: trivia is kept in the
	// tree as real children, so the source reconstructs exactly — including the
	// whitespace and newlines the parser never saw.
	for source in [
		r#"null"#,
		r#"42"#,
		r#""hello""#,
		r#"[]"#,
		r#"{}"#,
		r#"[1, 2, 3]"#,
		r#"{"a": 1}"#,
		r#"{ "a" : [ 1 , { "b" : true } ] }"#,
		"{\n\t\"nested\": {\n\t\t\"deep\": [null, false]\n\t}\n}",
		r#"{"escaped": "a \"quoted\" word", "exp": -1.5e10}"#,
	] {
		let (tree, errors) = parse(&table, source);
		assert_eq!(tree.text(), source, "round trip failed for {source:?}");
		assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	}
}

#[test]
fn the_root_is_the_concrete_value_not_a_wrapper() {
	// `value` is a *category* — a transparent rule. It emits no node of its own, so
	// the root of `{"a": 1}` is the `object` directly, with no `value` wrapper above it.
	let table = table();
	let (tree, _) = parse(&table, r#"{"a": 1}"#);

	match tree.root() {
		Node::Syntax(syntax) => assert_eq!(syntax.kind(), JsonSyntax::Object),
		Node::Token(_) => panic!("root should be a syntax node"),
	}
}

#[test]
fn a_scalar_root_is_a_literal() {
	let table = table();
	let (tree, _) = parse(&table, "42");

	let Node::Syntax(root) = tree.root() else {
		panic!("root should be a syntax node");
	};
	assert_eq!(root.kind(), JsonSyntax::Literal);
}

#[test]
fn malformed_input_still_round_trips_with_diagnostics() {
	let table = table();

	// Recovery, not rejection: a broken document still yields a tree that reproduces
	// every input byte, so an editor can keep working on it.
	for source in [r#"{"a": }"#, r#"[1, , 2]"#, r#"{"a" 1}"#, r#"[1, 2"#] {
		let (tree, errors) = parse(&table, source);
		assert_eq!(
			tree.text(),
			source,
			"lossless recovery failed for {source:?}"
		);
		assert!(errors > 0, "expected a diagnostic for {source:?}");
	}
}

#[test]
fn whitespace_is_trivia_and_the_generated_kind_says_so() {
	// `is_trivia` is generated from the grammar's `trivia_regex` terminals, so a tree
	// can classify its own trivia without consulting the parse table.
	use pulsars_json::JsonToken;
	use pulsars_syntax::TokenKind;

	assert!(JsonToken::Whitespace.is_trivia());
	assert!(!JsonToken::Number.is_trivia());
	assert!(!JsonToken::LBrace.is_trivia());
}

#[test]
fn strings_follow_rfc_8259_rather_than_almost() {
	// An example that quietly accepts non-JSON is worse than no example. The string
	// terminal permits only the defined escapes and forbids raw control characters, so
	// `"\q"` and a literal newline inside a string are rejected, not shrugged at.
	let table = table();

	for source in [
		r#""ok""#,
		r#""a \" b""#,
		r#""\\""#,
		r#""\/\b\f\n\r\t""#,
		r#""é""#,
		r#""é — non-ASCII is fine""#,
	] {
		let (_, errors) = parse(&table, source);
		assert_eq!(errors, 0, "{source:?} is valid JSON but was rejected");
	}

	for source in [
		r#""\q""#,          // not a defined escape
		"\"raw\nnewline\"", // unescaped control character
		"\"tab\there\"",
		r#""\u12""#, // short \u escape
	] {
		let (_, errors) = parse(&table, source);
		assert!(errors > 0, "{source:?} is not valid JSON but was accepted");
	}
}

#[test]
fn synthetic_repeat_rules_are_flattened() {
	// `object` is `{ member (, member)* }`, and the builder turns that `repeat` into a
	// synthetic rule. Synthetic rules are transparent — they emit no node — so the
	// members inline directly into `object` rather than nesting under a wrapper the
	// grammar never named.
	let table = table();
	let (tree, _) = parse(&table, r#"{"a":1,"b":2,"c":3}"#);

	let Node::Syntax(root) = tree.root() else {
		panic!("root should be a syntax node");
	};
	assert_eq!(root.kind(), JsonSyntax::Object);

	// Three members and no nested synthetic node: braces, commas and colons are tokens,
	// the members are the only syntax children.
	let members = root
		.children()
		.iter()
		.filter(|child| !matches!(child, Node::Token(_)))
		.count();
	assert_eq!(
		members, 3,
		"members should inline, not nest under a synthetic"
	);
}
