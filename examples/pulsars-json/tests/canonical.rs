//! Content addressing on a real language: strip trivia, serialize, hash the bytes.
//!
//! Two documents that differ only in formatting are the *same* JSON, and a
//! content-addressed pipeline must give them the same address — otherwise
//! reformatting a file re-addresses everything downstream of it.
//!
//! This is also the first end-to-end exercise of the generated id maps: serialization
//! keys on `terminal_id`/`rule_id` and decoding on their inverses, all four of which
//! `build.rs` generated from the grammar.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pulsars_json::{rule_kind, table, token_id, Json};
use pulsars_syntax::{deserialize_tree, serialize_tree, strip_trivia, Node, ParseTable};

fn tree(table: &ParseTable, source: &str) -> Node<Json> {
	let (tree, diagnostics) = pulsars_syntax::parse::<Json, _, _>(table, source, token_id, rule_kind);
	assert!(
		diagnostics.is_empty(),
		"unexpected diagnostics for {source:?}"
	);
	tree.root().clone()
}

/// The canonical bytes of a document: trivia stripped, then serialized.
fn canonical(table: &ParseTable, source: &str) -> Vec<u8> {
	serialize_tree(&strip_trivia(&tree(table, source))).expect("every JSON kind has an id")
}

/// A content address. The hash is the *caller's* choice — pulsars guarantees the
/// canonical form and the deterministic encoding, and takes no position on the digest.
/// A real pipeline would use SHA-256 here; this is a test, so `DefaultHasher` will do.
fn address(table: &ParseTable, source: &str) -> u64 {
	let hasher = &mut DefaultHasher::new();
	canonical(table, source).hash(hasher);
	hasher.finish()
}

#[test]
fn reformatting_does_not_change_the_address() {
	let table = table();
	let compact = r#"{"name":"pulsars","tags":[1,2],"ok":true}"#;

	// Same document, formatted every way a person or a formatter might.
	for source in [
		r#"{ "name" : "pulsars" , "tags" : [ 1 , 2 ] , "ok" : true }"#,
		"{\n  \"name\": \"pulsars\",\n  \"tags\": [1, 2],\n  \"ok\": true\n}",
		"{\n\t\"name\":\"pulsars\",\n\t\"tags\":[\n\t\t1,\n\t\t2\n\t],\n\t\"ok\":true\n}",
		"   {\"name\":\"pulsars\",\"tags\":[1,2],\"ok\":true}   ",
	] {
		assert_eq!(
			address(&table, source),
			address(&table, compact),
			"reformatting changed the address for {source:?}"
		);
	}
}

#[test]
fn a_real_change_does_change_the_address() {
	// The control. Without this the test above would pass just as well if every
	// document hashed to the same value — which is exactly the failure mode the
	// `Option` id maps exist to prevent.
	let table = table();
	let base = address(&table, r#"{"a":1}"#);

	for different in [
		r#"{"a":2}"#,       // different value
		r#"{"b":1}"#,       // different key
		r#"{"a":"1"}"#,     // string, not number
		r#"[{"a":1}]"#,     // wrapped
		r#"{"a":1,"b":2}"#, // extra member
	] {
		assert_ne!(
			address(&table, different),
			base,
			"{different:?} should not share an address with {{\"a\":1}}"
		);
	}
}

#[test]
fn key_order_is_significant() {
	// Worth pinning as a decision rather than leaving implicit: the canonical form is
	// the *syntax* tree with trivia removed. It does not reorder members, so these are
	// two different documents. Order-insensitive addressing would be a semantic layer
	// on top, and is the consumer's business, not the syntax layer's.
	let table = table();
	assert_ne!(
		address(&table, r#"{"a":1,"b":2}"#),
		address(&table, r#"{"b":2,"a":1}"#)
	);
}

#[test]
fn the_canonical_tree_round_trips_through_serialization() {
	// Decoding runs the generated `from_terminal_id`/`from_rule_id`, so this checks
	// both directions of the id maps agree.
	let table = table();
	let source = r#"{ "a" : [ 1 , null ] }"#;

	let stripped = strip_trivia(&tree(&table, source));
	let bytes = serialize_tree(&stripped).expect("serializable");
	let decoded: Node<Json> = deserialize_tree(&bytes).expect("round trip");

	assert_eq!(
		serialize_tree(&decoded).expect("serializable"),
		bytes,
		"a decoded tree must re-serialize identically"
	);
	assert_eq!(decoded.structural_hash(), stripped.structural_hash());
}

#[test]
fn stripping_keeps_the_original_tree_lossless() {
	// The stripped tree is an identity artifact only — the parsed tree it came from is
	// untouched and still reproduces the source byte for byte.
	let table = table();
	let source = "{\n  \"a\": 1\n}";
	let original = tree(&table, source);

	let _ = strip_trivia(&original);

	fn text(node: &Node<Json>) -> String {
		match node {
			Node::Token(token) => token.value().to_owned(),
			Node::Syntax(syntax) => syntax.children().iter().map(text).collect(),
		}
	}
	assert_eq!(text(&original), source);
}
