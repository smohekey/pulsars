//! `strip_trivia` and the memoized structural hash, on a real generated language.
//!
//! These moved here from `crates/pulsars-syntax/tests/strip_trivia.rs` when the
//! `#[derive(TokenKind)]` macro was removed: a `Language` impl now comes only from
//! `build.rs`, so the crate's own tests can no longer define one. Exercising this
//! against JSON is better anyway — the old test language was a two-token toy.
//!
//! `canonical.rs` covers the content-addressing story on top of these primitives.

use pulsars_json::{rule_kind, table, token_id, Json};
use pulsars_syntax::{
	deserialize_tree, serialize_tree, strip_trivia, strip_trivia_in, Cache, Node, NonTrivialEvent,
	ParseTable, Syntax, SyntaxKind, TokenKind,
};

fn tree(table: &ParseTable, source: &str) -> Node<Json> {
	let (tree, diagnostics) = pulsars_syntax::parse::<Json, _, _>(table, source, token_id, rule_kind);
	assert!(
		diagnostics.is_empty(),
		"unexpected diagnostics for {source:?}"
	);
	tree.root().clone()
}

/// Every token in the tree, in order — the readable view of what survived a strip.
fn tokens(node: &Node<Json>) -> Vec<String> {
	match node {
		Node::Token(token) => vec![token.value().to_owned()],
		Node::Syntax(syntax) => syntax.children().iter().flat_map(tokens).collect(),
	}
}

#[test]
fn stripping_removes_trivia_and_nothing_else() {
	let table = table();
	let source = " { \"a\" : 1 } ";

	assert_eq!(
		tokens(&tree(&table, source)),
		[" ", "{", " ", "\"a\"", " ", ":", " ", "1", " ", "}", " "],
		"the parsed tree should be lossless"
	);
	assert_eq!(
		tokens(&strip_trivia(&tree(&table, source))),
		["{", "\"a\"", ":", "1", "}"]
	);
}

#[test]
fn stripping_is_idempotent_and_non_destructive() {
	let table = table();
	let original = tree(&table, "{ \"a\": 1 }");

	let once = strip_trivia(&original);
	let twice = strip_trivia(&once);
	assert_eq!(
		serialize_tree(&once).expect("serializable"),
		serialize_tree(&twice).expect("serializable")
	);

	// The original is untouched: it still reproduces the source byte for byte.
	assert_eq!(tokens(&original).concat(), "{ \"a\": 1 }");
}

#[derive(Debug, Eq, PartialEq)]
enum Projected {
	Syntax(&'static str, usize),
	Token(&'static str, String),
}

fn non_trivial_events(syntax: &Syntax<Json>) -> Vec<Projected> {
	let mut events = Vec::new();
	syntax.non_trivial().walk(|event| match event {
		NonTrivialEvent::Syntax { kind, children } => {
			events.push(Projected::Syntax(kind.name(), children));
		}
		NonTrivialEvent::Token { kind, text } => {
			assert!(!kind.is_trivia());
			events.push(Projected::Token(kind.name(), text.to_owned()));
		}
	});
	events
}

#[test]
fn non_trivial_is_a_lossless_tree_view_without_trivia() {
	let table = table();
	let spaced = tree(&table, " { \"a\" : 1 } ");
	let compact = tree(&table, "{\"a\":1}");
	let changed = tree(&table, "{\"a\":2}");

	let Node::Syntax(spaced_syntax) = &spaced else {
		panic!("root should be a syntax node");
	};
	let Node::Syntax(compact_syntax) = &compact else {
		panic!("root should be a syntax node");
	};
	let Node::Syntax(changed_syntax) = &changed else {
		panic!("root should be a syntax node");
	};

	assert_eq!(
		spaced_syntax.non_trivial(),
		compact_syntax.non_trivial(),
		"formatting should not affect the projection"
	);
	assert_ne!(
		spaced_syntax.non_trivial(),
		changed_syntax.non_trivial(),
		"significant token text should remain part of the projection"
	);
	assert_eq!(
		non_trivial_events(spaced_syntax),
		non_trivial_events(compact_syntax)
	);

	let retained = spaced_syntax.non_trivial();
	assert!(
		Node::from(retained.syntax().clone()).ptr_eq(&spaced),
		"the projection should retain the original green allocation"
	);
	assert_eq!(
		tokens(&Node::from(retained.syntax().clone())).concat(),
		" { \"a\" : 1 } ",
		"the retained syntax should remain lossless"
	);
}

#[test]
fn a_shared_cache_makes_canonical_trees_pointer_equal() {
	// The reason `strip_trivia_in` takes a cache: a consumer memoizing on subtree
	// identity gets `ptr_eq` rather than a deep compare.
	let table = table();
	let mut cache = Cache::new();

	let spaced = strip_trivia_in(&tree(&table, "{ \"a\" : 1 }"), &mut cache);
	let compact = strip_trivia_in(&tree(&table, "{\"a\":1}"), &mut cache);

	assert!(
		spaced.ptr_eq(&compact),
		"identical canonical trees interned in one cache should share an allocation"
	);
}

#[test]
fn structural_hash_tracks_structure_not_provenance() {
	let table = table();

	let a = strip_trivia(&tree(&table, "{ \"a\": 1 }"));
	let b = strip_trivia(&tree(&table, "{\"a\":1}"));
	let c = strip_trivia(&tree(&table, "{\"a\":2}"));

	assert_eq!(
		a.structural_hash(),
		b.structural_hash(),
		"trees built from different sources but identical in shape should hash equal"
	);
	assert_ne!(a.structural_hash(), c.structural_hash());
}

#[test]
fn a_cache_free_rebuild_hashes_the_same_as_a_cached_build() {
	// `Cursor`'s edit path calls `Syntax::new` directly, bypassing the `Cache` that
	// computes the interning hash. Both must arrive at the same number, or the memoized
	// hash and the cache key would disagree. This is the invariant the feature rests on.
	let table = table();
	let root = tree(&table, "{\"a\":1}");

	let Node::Syntax(syntax) = &root else {
		panic!("root should be a syntax node");
	};
	let rebuilt = Syntax::new(syntax.kind(), syntax.children().to_vec().into_iter());

	assert_eq!(rebuilt.structural_hash(), syntax.structural_hash());
}

#[test]
fn an_unknown_id_is_rejected_rather_than_decoded_as_an_error_node() {
	let table = table();
	let mut bytes = serialize_tree(&tree(&table, "{\"a\":1}")).expect("serializable");

	// Corrupt the root's rule id (tag byte, then 8 LE bytes) to one this language has no
	// kind for. Before the id maps became `Option` this decoded happily into an `Error`
	// node, so a blob written for a different language produced a plausible-looking tree
	// of garbage.
	bytes[1..9].copy_from_slice(&99u64.to_le_bytes());

	let error = deserialize_tree::<Json>(&bytes).expect_err("id 99 is unknown");
	assert!(
		matches!(
			error,
			pulsars_syntax::DeserializeError::UnknownId {
				field: "rule id",
				value: 99
			}
		),
		"expected an UnknownId error, got {error:?}"
	);
}

#[test]
fn interning_survives_the_cache_growing() {
	// Regression: `Cache`'s insert passed `|_| hash` as the closure hashbrown uses to
	// rehash *existing* keys when the table grows, so the first resize sent every entry
	// to one bucket and every later lookup missed. Dedup silently stopped working after
	// four distinct tokens — structural sharing, which is the point of the green tree,
	// was off for all but the smallest inputs.
	//
	// A small tree cannot see this: it needs enough distinct nodes to trigger a resize.
	let table = table();
	let mut cache = Cache::new();

	// Deliberately more members than a hash table's initial capacity.
	let wide: String = (0..64)
		.map(|i| format!("\"k{i}\": {i}"))
		.collect::<Vec<_>>()
		.join(", ");
	let source = format!("{{{wide}}}");

	let first = strip_trivia_in(&tree(&table, &source), &mut cache);
	let second = strip_trivia_in(&tree(&table, &source), &mut cache);

	assert!(
		first.ptr_eq(&second),
		"a 64-member object must still intern to one tree once the cache has resized"
	);
}
