//! A pratt `optional_index` led (`T[]` vs `T[K]`) — the `OptionalIndexTail` peek, the only
//! fully-unexercised runtime arm before this grammar existed. The led is `[ expr? ]`: after
//! the `[`, the driver peeks and parses an inner expression *only* if the `]` doesn't follow
//! immediately (`driver.rs`, `Frame::OptionalIndexTail`). Both arms — empty and inner — are
//! pinned here, plus that the inner is a genuine sub-expression (it nests) and that the `]`
//! is required.

use pulsars_arrow::optional_index::{rule_kind, table, token_id, OptionalIndex};
use pulsars_syntax::{Cursor, ParseTable};

fn parse(table: &ParseTable, source: &str) -> (String, usize, Cursor<OptionalIndex>) {
	let (tree, diagnostics) =
		pulsars_syntax::parse::<OptionalIndex, _, _>(table, source, token_id, rule_kind);
	(tree.text(), diagnostics.len(), tree.cursor())
}

/// The node-kind shape, tokens dropped — so a nested inner *expression* shows up as a child
/// `index` node while a bare-name inner (a token) does not.
fn shape(cursor: &Cursor<OptionalIndex>) -> String {
	if cursor.is_token() {
		return String::new();
	}
	let kids: Vec<String> = cursor
		.children()
		.iter()
		.filter(|c| !c.is_token())
		.map(shape)
		.collect();
	if kids.is_empty() {
		cursor.kind().to_owned()
	} else {
		format!("{}({})", cursor.kind(), kids.join(","))
	}
}

fn shape_of(table: &ParseTable, source: &str) -> String {
	let (text, errors, cursor) = parse(table, source);
	assert_eq!(text, source, "round trip failed for {source:?}");
	assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	shape(&cursor)
}

#[test]
fn an_optional_index_parses_with_and_without_an_inner_expression() {
	let table = table();

	// tok == close: the `]` follows the `[` immediately, so no inner expression is parsed.
	// A single `index` node, its `element` the bare `T`.
	assert_eq!(shape_of(&table, "T[]"), "index");

	// tok != close: `K` follows the `[`, so the inner-expression arm runs and consumes it.
	// Still a single `index` node (the inner `K` is a bare atom, i.e. a token) — but the
	// 0-error round trip is only possible *because* the peek parsed `K` as the inner rather
	// than choking on an unexpected token before `]`.
	assert_eq!(shape_of(&table, "T[K]"), "index");
}

#[test]
fn the_inner_is_a_genuine_sub_expression() {
	let table = table();

	// The inner is itself an `optional_index`, so it climbs to its own `index` node nested
	// inside the outer one — proof the tok != close arm parses a full sub-expression, not
	// just a lone token it happens to swallow.
	assert_eq!(shape_of(&table, "T[U[]]"), "index(index)");

	// The led is left-associative: `T[K][J]` is `(T[K])[J]`, the outer index taking the whole
	// `T[K]` as its element — another nested `index`.
	assert_eq!(shape_of(&table, "T[K][J]"), "index(index)");
}

#[test]
fn the_closing_bracket_is_required() {
	let table = table();

	// An unclosed index is reported (and still lossless): the peek's close terminal is not
	// optional — only the *inner expression* is.
	let (text, errors, _) = parse(&table, "T[");
	assert_eq!(text, "T[", "recovery stays lossless");
	assert!(errors > 0, "a missing `]` must be reported");
}
