//! The `SyntaxEditor` source-string edit API — `replace_source` and `insert_source` —
//! exercised through the JSON front-end (the editor is language-generic, but needs a
//! concrete grammar to have rules to re-parse against).
//!
//! Both edit by *re-parsing a source string as a rule* rather than by building nodes:
//! `replace_source` re-parses the node's own rule; `insert_source` infers the rule from a
//! sibling. The `[1, 2, 3]` array gives `literal` element nodes at child indices 1/3/5 with
//! `[`, `,`, `]` delimiter tokens between them — enough to test that `insert_source` models
//! on an element and not on a delimiter.

use pulsars_json::{rule_kind, table, token_id, Json};
use pulsars_syntax::{Node, SyntaxEditor};

fn tree_of(source: &str) -> Node<Json> {
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Json, _, _>(&table(), source, token_id, rule_kind);
	assert_eq!(diagnostics.len(), 0, "fixture parses cleanly: {source:?}");
	tree.root().clone()
}

/// Re-parse `text` end-to-end and assert it is byte-identical and error-free — an edited
/// tree must still be a well-formed, lossless parse of its own text.
fn assert_reparses_to(t: &pulsars_syntax::ParseTable, text: &str) {
	let (reparsed, diagnostics) = pulsars_syntax::parse::<Json, _, _>(t, text, token_id, rule_kind);
	assert_eq!(
		diagnostics.len(),
		0,
		"edited text reparses cleanly: {text:?}"
	);
	assert_eq!(reparsed.text(), text, "edited text round-trips: {text:?}");
}

#[test]
fn replace_source_reparses_a_node_as_its_own_rule() {
	let t = table();
	let mut ed = SyntaxEditor::new(tree_of("[1, 2, 3]"), &t, token_id, rule_kind);
	let root = ed.root_handle();

	// Child 1 is the first element — a `literal` node. `replace_source` re-parses "99" as
	// that same `literal` rule and splices it in.
	let first = ed.child(root, 1).unwrap();
	assert_eq!(ed.node_kind(first), Some("literal"));

	assert!(ed.replace_source(first, "99"));
	assert_eq!(ed.text(), "[99, 2, 3]");
	assert_reparses_to(&t, &ed.text());
}

#[test]
fn replace_source_rejects_a_token() {
	let t = table();
	let mut ed = SyntaxEditor::new(tree_of("[1]"), &t, token_id, rule_kind);
	let root = ed.root_handle();

	// Child 0 is the `[` token: a leaf, not a syntax node, so it has no rule to re-parse a
	// source string as. The edit must be refused and leave the tree untouched.
	let lbracket = ed.child(root, 0).unwrap();
	assert_eq!(ed.is_token(lbracket), Some(true));
	assert!(!ed.replace_source(lbracket, "{}"));
	assert_eq!(
		ed.text(),
		"[1]",
		"a rejected edit leaves the tree unchanged"
	);
}

#[test]
fn insert_source_models_the_new_node_on_a_sibling_not_a_delimiter() {
	let t = table();
	let mut ed = SyntaxEditor::new(tree_of("[1, 2, 3]"), &t, token_id, rule_kind);
	let root = ed.root_handle();

	// Insert just before the closing `]` (index 6). The child *at* that index is the
	// `RBracket` token, which has no rule to parse " 4" as — a naive `child(i)` model would
	// fail here. `insert_source` instead models on the nearest syntax-node sibling (the
	// `literal` at index 5), so " 4" parses as a `literal`.
	let inserted = ed
		.insert_source(root, 6, " 4")
		.expect("models on the literal sibling, not the RBracket token");
	assert_eq!(ed.node_kind(inserted), Some("literal"));
	assert_eq!(ed.text(), "[1, 2, 3 4]");

	// A handle to the inserted node resolves to exactly what was parsed.
	assert_eq!(ed.node_text(inserted).as_deref(), Some(" 4"));
}

#[test]
fn insert_source_models_on_the_following_sibling_when_none_precedes() {
	let t = table();
	let mut ed = SyntaxEditor::new(tree_of("[1, 2]"), &t, token_id, rule_kind);
	let root = ed.root_handle();

	// Insert at index 0 — before the opening `[`. No syntax-node sibling precedes the
	// insertion point, so the heuristic falls through to the nearest one *after* it (the
	// `literal` at index 1), still parsing "0" as a `literal` rather than failing on the
	// `[` token.
	let inserted = ed
		.insert_source(root, 0, "0")
		.expect("models on the following literal when none precedes");
	assert_eq!(ed.node_kind(inserted), Some("literal"));
	assert_eq!(ed.text(), "0[1, 2]");
}
