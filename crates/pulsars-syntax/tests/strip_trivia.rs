//! The contract of `strip_trivia`: two sources differing only in whitespace and comments
//! parse to trees that strip to the *same* canonical tree — and therefore serialize to
//! identical bytes.
//!
//! That last step is the real assertion. A content-addressed consumer addresses an artifact by
//! `hash(serialize_tree(strip_trivia(root)))`, so byte equality of the serialized canonical form
//! is exactly the property that makes reformatting a file a no-op downstream.
//!
//! Unlike the other test languages here, `Calc` implements `terminal_id`/`rule_id` and their
//! inverses. Without them `serialize_tree` refuses to run at all, which is the point: an
//! unmapped kind has no id to write, and writing a placeholder would give two structurally
//! unrelated trees the same bytes — and so the same content address.
//! `different_tokens_serialize_differently` is the guard that the ids really do discriminate.

use pulsars_syntax::{
	serialize_tree, strip_trivia, strip_trivia_with, Cache, Language, Node, ParseTable, SyntaxKind,
	SyntaxTree, TokenKind,
};
use pulsars_syntax_builder::{
	named_regex, named_token, repeat, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
};

// ── The language (lexer side: derived; tree side: hand-written) ──────────────

// The `terminal_id`s are the ids the builder assigns when it compiles this grammar (exact
// literals first, then regexes in discovery order) — the same map `token_id` below spells
// out. Serialization keys on them, and a kind without one cannot be serialized at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, pulsars_syntax::TokenKind)]
#[language(Calc)]
pub enum CalcToken {
	#[regex("[0-9]+")]
	#[terminal_id(1)]
	Number,
	#[literal("+")]
	#[terminal_id(0)]
	Plus,
	#[regex(r"[ \t\n]+")]
	#[terminal_id(2)]
	#[trivia]
	Whitespace,
	#[regex(r"/\*[^*]*\*/")]
	#[terminal_id(3)]
	#[trivia]
	Comment,
	#[eof]
	Eof,
	#[error]
	#[terminal_id(4)]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalcSyntax {
	Sum,
	Repeat,
	Error,
	/// Deliberately has no rule id, to exercise the unserializable-kind path.
	Unmapped,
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
			CalcSyntax::Unmapped => "Unmapped",
		}
	}

	// Serialization keys on these, so the round trip is only meaningful with them overridden.
	fn rule_id(&self) -> Option<usize> {
		Some(match self {
			CalcSyntax::Sum => 0,
			CalcSyntax::Repeat => 1,
			CalcSyntax::Error => 2,
			CalcSyntax::Unmapped => return None,
		})
	}

	fn from_rule_id(id: usize) -> Option<Self> {
		Some(match id {
			0 => CalcSyntax::Sum,
			1 => CalcSyntax::Repeat,
			2 => CalcSyntax::Error,
			_ => return None,
		})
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
// sum = Number (Plus Number)*  ; Whitespace and Comment are trivia (in no production).

fn number() -> Terminal {
	terminal("Number", || named_regex("Number", "[0-9]+"))
}
fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
}
fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t\n]+"))
}
fn comment() -> Terminal {
	terminal("Comment", || trivia_regex("Comment", r"/\*[^*]*\*/"))
}
fn sum() -> Rule {
	rule("sum", |_me| seq((&number(), repeat(seq((&plus(), &number()))))))
}

fn calc_table() -> ParseTable {
	Grammar::build((), |language| {
		language
			.name("calc")
			.root(sum())
			.trivia(vec![whitespace(), comment()])
	})
	.expect("fully defined")
	.compile()
	.expect("LL(1)")
}

fn token_id(kind: CalcToken) -> usize {
	match kind {
		CalcToken::Plus => 0,
		CalcToken::Number => 1,
		CalcToken::Whitespace => 2,
		CalcToken::Comment => 3,
		CalcToken::Error => 4, // past the real terminals: lookup rejects it
		CalcToken::Eof => unreachable!("eof is never lexed"),
	}
}

fn rule_kind(rule: usize) -> CalcSyntax {
	match rule {
		0 => CalcSyntax::Sum,
		_ => CalcSyntax::Repeat,
	}
}

fn build(table: &ParseTable, input: &str) -> SyntaxTree<Calc> {
	let (tree, diagnostics) = pulsars_syntax::parse::<Calc, _, _>(table, input, token_id, rule_kind);
	assert!(
		diagnostics.is_empty(),
		"unexpected diagnostics for {input:?}"
	);
	tree
}

/// The canonical bytes a content-addressed consumer would hash.
fn canonical(table: &ParseTable, input: &str) -> Vec<u8> {
	serialize_tree(&strip_trivia(build(table, input).root())).expect("every kind has an id")
}

/// Every token in the tree, in order — the reader-friendly view of what survived.
fn tokens(node: &Node<Calc>) -> Vec<String> {
	match node {
		Node::Token(token) => vec![token.value().to_owned()],
		Node::Syntax(syntax) => syntax.children().iter().flat_map(tokens).collect(),
	}
}

// ── Feature 1: stripping ─────────────────────────────────────────────────────

#[test]
fn trees_differing_only_in_trivia_strip_to_identical_bytes() {
	let table = calc_table();
	let expected = canonical(&table, "1+2");

	for input in ["1 + 2", "1  +\t2", "1\n+\n2", " 1 + 2 ", "1 /*note*/ + 2"] {
		assert_eq!(
			canonical(&table, input),
			expected,
			"{input:?} should strip to the same canonical tree as \"1+2\""
		);
	}
}

#[test]
fn different_tokens_serialize_differently() {
	// The negative control for the test above: if the ids failed to discriminate between
	// kinds, *everything* would compare equal — including these — and the trivia-invariance
	// assertion would be vacuous rather than meaningful.
	let table = calc_table();

	assert_ne!(canonical(&table, "1+2"), canonical(&table, "1+3"));
	assert_ne!(canonical(&table, "1+2"), canonical(&table, "1+2+3"));
}

#[test]
fn stripping_removes_trivia_and_nothing_else() {
	let table = calc_table();
	let tree = build(&table, " 1 /*c*/ + 2 ");

	assert_eq!(
		tokens(tree.root()),
		[" ", "1", " ", "/*c*/", " ", "+", " ", "2", " "],
		"the parsed tree should be lossless"
	);
	assert_eq!(tokens(&strip_trivia(tree.root())), ["1", "+", "2"]);
}

#[test]
fn stripping_is_idempotent_and_non_destructive() {
	let table = calc_table();
	let tree = build(&table, "1 + 2");

	let once = strip_trivia(tree.root());
	let twice = strip_trivia(&once);
	assert_eq!(
		serialize_tree(&once).expect("serializable"),
		serialize_tree(&twice).expect("serializable")
	);

	// The original is untouched: it still reconstructs the source byte for byte.
	assert_eq!(tree.text(), "1 + 2");
}

#[test]
fn a_shared_cache_makes_canonical_trees_pointer_equal() {
	// The reason `strip_trivia_with` takes a cache: a consumer memoizing on subtree identity
	// gets `ptr_eq` rather than a deep compare.
	let table = calc_table();
	let mut cache = Cache::new();

	let sparse = strip_trivia_with(build(&table, "1 + 2").root(), &mut cache, |k| k.is_trivia());
	let dense = strip_trivia_with(build(&table, "1+2").root(), &mut cache, |k| k.is_trivia());

	assert!(
		sparse.ptr_eq(&dense),
		"identical canonical trees interned in one cache should share an allocation"
	);
}

#[test]
fn an_explicit_predicate_overrides_the_token_kind_default() {
	// The escape hatch for a language that resolves trivia at runtime rather than from a
	// generated `is_trivia`. Here it strips the `+` tokens, which are not trivia at all.
	let table = calc_table();
	let tree = build(&table, "1 + 2");

	let stripped = strip_trivia_with(tree.root(), &mut Cache::new(), |kind| {
		matches!(kind, CalcToken::Plus)
	});

	assert_eq!(tokens(&stripped), ["1", " ", " ", "2"]);
}

// ── Feature 2: the memoized structural hash ──────────────────────────────────

#[test]
fn structural_hash_tracks_structure_not_provenance() {
	let table = calc_table();

	let a = strip_trivia(build(&table, "1 + 2").root());
	let b = strip_trivia(build(&table, "1/*x*/+2").root());
	let c = strip_trivia(build(&table, "1 + 3").root());

	assert_eq!(
		a.structural_hash(),
		b.structural_hash(),
		"trees built from different sources but identical in shape should hash equal"
	);
	assert_ne!(a.structural_hash(), c.structural_hash());
}

#[test]
fn a_cache_free_rebuild_hashes_the_same_as_a_cached_build() {
	// `Cursor`'s edit path calls `Syntax::new` directly, bypassing the `Cache` that computes
	// the interning hash. Both must arrive at the same number, or the memoized hash and the
	// cache key would disagree. This is the invariant the whole feature rests on.
	let table = calc_table();
	let tree = build(&table, "1+2");

	let Node::Syntax(root) = tree.root() else {
		panic!("root should be a syntax node");
	};

	let rebuilt = pulsars_syntax::Syntax::new(root.kind(), root.children().to_vec().into_iter());

	assert_eq!(rebuilt.structural_hash(), root.structural_hash());
}

// ── Ids: the failure paths ───────────────────────────────────────────────────

#[test]
fn a_kind_without_an_id_cannot_be_serialized() {
	// The whole reason `serialize_tree` is fallible. Writing a placeholder here would give
	// this tree the same bytes as any *other* tree of unmapped kinds — and a content-addressed
	// consumer would then file two unrelated artifacts under one address.
	let node: Node<Calc> = Node::Syntax(pulsars_syntax::Syntax::new(
		CalcSyntax::Unmapped,
		std::iter::empty(),
	));

	let error = serialize_tree(&node).expect_err("an unmapped kind has no id to write");

	assert!(
		matches!(
			error,
			pulsars_syntax::SerializeError::UnmappedSyntaxKind { name: "Unmapped" }
		),
		"expected the offending kind to be named, got {error:?}"
	);
}

#[test]
fn an_unknown_id_is_rejected_rather_than_decoded_as_an_error_node() {
	let table = calc_table();
	let mut bytes = serialize_tree(build(&table, "1+2").root()).expect("serializable");

	// Corrupt the root's rule id (tag byte, then 8 LE bytes) to one this language has no
	// kind for. Previously this decoded happily into an `Error` node, so a blob written for
	// a different language produced a plausible-looking tree of garbage.
	bytes[1..9].copy_from_slice(&99u64.to_le_bytes());

	let error = pulsars_syntax::deserialize_tree::<Calc>(&bytes).expect_err("id 99 is unknown");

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
