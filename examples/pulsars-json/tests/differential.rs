//! Differential test: the two parser implementations must agree.
//!
//! The companion to `examples/pulsars-arithmetic/tests/differential.rs`, which explains
//! the setup. That one drives the Pratt climb; this one drives the ordinary LL(1)
//! machinery (`opt`, `repeat`, nested rules, a transparent category), so between them
//! they cover both halves of the deterministic PDA.
//!
//! The harness is duplicated rather than shared because each example is its own crate
//! and the two are typed against different languages. It is short enough to be worth
//! the duplication.

use pulsars_json::{rule_kind, table, token_id, Json};
use pulsars_syntax::{token_ids, Cursor, Event, ParseTable};

/// The node-kind shape, tokens dropped — the comparable part (the id stream has no
/// trivia, the tree keeps it).
fn shape_from_tree(cursor: &Cursor<Json>) -> String {
	if cursor.is_token() {
		return String::new();
	}
	let kids: Vec<String> = cursor
		.children()
		.iter()
		.filter(|c| !c.is_token())
		.map(shape_from_tree)
		.collect();
	let kind = normalize(cursor.kind());
	if kids.is_empty() {
		kind
	} else {
		format!("{}({})", kind, kids.join(","))
	}
}

/// The same shape folded out of the deterministic driver's event log.
fn shape_from_events(events: &[Event], table: &ParseTable) -> String {
	let mut stack: Vec<(String, Vec<String>)> = Vec::new();
	let mut roots: Vec<String> = Vec::new();

	for event in events {
		match event {
			Event::Open(rule) => {
				let name = normalize(table.rule_names.get(*rule).map_or("?", String::as_str));
				stack.push((name, Vec::new()));
			}
			Event::OpenError => stack.push(("!error".to_owned(), Vec::new())),
			Event::Close => {
				let (name, kids) = stack.pop().expect("balanced event stream");
				let shape = if kids.is_empty() {
					name
				} else {
					format!("{}({})", name, kids.join(","))
				};
				match stack.last_mut() {
					Some((_, parent)) => parent.push(shape),
					None => roots.push(shape),
				}
			}
			Event::Advance { .. } | Event::Diagnostic(_) | Event::Marker | Event::MarkerEnd => {}
			Event::OpenAt(..) | Event::OpenAtMarker(..) => {
				unreachable!("the deterministic driver does not emit retroactive opens")
			}
		}
	}

	roots.join(",")
}

fn normalize(kind: &str) -> String {
	if kind.eq_ignore_ascii_case("error") {
		"!error".to_owned()
	} else {
		kind.to_owned()
	}
}

fn both(table: &ParseTable, source: &str) -> ((String, bool), (String, bool)) {
	let (tree, forking_diagnostics) =
		pulsars_syntax::parse::<Json, _, _>(table, source, token_id, rule_kind);
	assert_eq!(tree.text(), source, "the forking driver must stay lossless");

	let ids = token_ids::<Json, _>(table, source, 0, token_id);
	let events = table.parse(ids);
	let deterministic_bad = events.iter().any(|e| matches!(e, Event::Diagnostic(_)));

	(
		(
			shape_from_tree(&tree.cursor()),
			!forking_diagnostics.is_empty(),
		),
		(shape_from_events(&events, table), deterministic_bad),
	)
}

const VALID: &[&str] = &[
	"null",
	"true",
	"false",
	"42",
	"-1.5e10",
	r#""text""#,
	"[]",
	"{}",
	"[1, 2, 3]",
	r#"{"a": 1}"#,
	r#"{"a": 1, "b": 2, "c": 3}"#,
	r#"{"nested": {"deep": [null, false]}}"#,
	r#"[[[1]]]"#,
	r#"[{"a": [1, {"b": 2}]}]"#,
	r#"{"escaped": "a \"quoted\" word"}"#,
	r#"{"mixed": [1, "two", true, null, {"three": 3}]}"#,
];

const MALFORMED: &[&str] = &[
	r#"{"a": }"#,
	r#"[1, , 2]"#,
	r#"{"a" 1}"#,
	"[1, 2",
	"{",
	"[",
	r#"{"a":"#,
	"]",
	"}",
	",",
	r#"{"a": 1,}"#,
	r#"[1 2]"#,
];

#[test]
fn both_parsers_agree_on_well_formed_input() {
	let table = table();

	for source in VALID {
		let ((forking, forking_bad), (deterministic, deterministic_bad)) = both(&table, source);

		assert_eq!(
			forking, deterministic,
			"parsers disagree on the shape of {source:?}"
		);
		assert!(
			!forking_bad && !deterministic_bad,
			"{source:?} is well-formed but was diagnosed \
			 (forking={forking_bad}, deterministic={deterministic_bad})"
		);
	}
}

#[test]
fn both_parsers_agree_on_whether_input_is_malformed() {
	let table = table();

	for source in MALFORMED {
		let ((_, forking_bad), (_, deterministic_bad)) = both(&table, source);

		assert_eq!(
			forking_bad, deterministic_bad,
			"parsers disagree on whether {source:?} is malformed \
			 (forking={forking_bad}, deterministic={deterministic_bad})"
		);
	}
}

#[test]
fn both_parsers_agree_on_every_truncation_of_every_valid_input() {
	// Every prefix of every valid document: the generated corpus that found the
	// unterminated-argument-list divergence in the arithmetic example.
	let table = table();
	let mut checked = 0;

	for source in VALID {
		for end in 1..source.len() {
			if !source.is_char_boundary(end) {
				continue;
			}
			let prefix = &source[..end];
			let ((_, forking_bad), (_, deterministic_bad)) = both(&table, prefix);

			assert_eq!(
				forking_bad, deterministic_bad,
				"parsers disagree on whether {prefix:?} (prefix of {source:?}) is malformed \
				 (forking={forking_bad}, deterministic={deterministic_bad})"
			);
			checked += 1;
		}
	}

	assert!(
		checked > 100,
		"expected a substantial corpus, got {checked}"
	);
}
