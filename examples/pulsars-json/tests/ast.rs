//! The generated typed AST: reading a document through role accessors, and editing it
//! through role mutators.
//!
//! Every name used here — `Object`, `members()`, `push_member`, `Value::Object` — was
//! derived from the grammar. Nothing in `build.rs` names them; they follow from the
//! rule names and the `named()` captures.

use pulsars_json::ast::{self, AstNode, Editor, Value};

/// The whole document's current source, read back through the shared editor. Every
/// typed node holds a clone of the same editor, so this reflects any edit made
/// through any node.
fn document(node: &impl AstNode<Editor = Editor>) -> String {
	node.editor().borrow().text()
}

fn key_text(key: &ast::Key) -> String {
	key.value().expect("every key has a string token")
}

#[test]
fn generated_ast_values_are_send_and_sync() {
	fn assert_send_sync<T: Send + Sync>() {}

	assert_send_sync::<Editor>();
	assert_send_sync::<Value>();
}

#[test]
fn immutable_editor_borrows_may_overlap_across_threads() {
	let value = ast::parse(r#"{"answer": 42}"#);
	let editor = value.editor().clone();
	let first = editor.borrow();
	let worker_editor = editor.clone();
	let (ready_sender, ready_receiver) = std::sync::mpsc::sync_channel(0);
	let (sender, receiver) = std::sync::mpsc::sync_channel(0);

	let worker = std::thread::spawn(move || {
		ready_sender
			.send(())
			.expect("reader should remain connected");
		let second = worker_editor.borrow();
		sender
			.send(second.text())
			.expect("reader should remain connected");
	});

	ready_receiver.recv().expect("reader thread should start");
	assert_eq!(
		receiver
			.recv_timeout(std::time::Duration::from_secs(5))
			.expect("a second immutable borrow should not wait for the first"),
		r#"{"answer": 42}"#,
	);
	drop(first);
	worker.join().expect("reader thread should finish");
}

#[test]
fn typed_parsing_retains_diagnostics_and_rebuilds_from_an_immutable_snapshot() {
	let source = r#"{"answer":}"#;
	let (root, diagnostics) = ast::parse_with_diagnostics(source);
	assert!(!diagnostics.is_empty());
	assert_eq!(document(&root), source);

	let snapshot = root.syntax().expect("parsed root should remain current");
	let rebuilt = ast::from_syntax(snapshot.clone()).expect("snapshot should cast to the root type");
	assert_eq!(document(&rebuilt), source);
	assert_eq!(
		rebuilt
			.syntax()
			.expect("rebuilt root should remain current")
			.content_id(),
		snapshot.content_id()
	);

	assert_eq!(document(&ast::parse(source)), source);
}

// ── Reading ──────────────────────────────────────────────────────────────────

#[test]
fn a_category_parses_to_its_concrete_variant() {
	// `value` is transparent, so the typed root is the `Value` enum and each document
	// lands on the arm matching its concrete kind.
	assert!(matches!(ast::parse(r#"{"a": 1}"#), Value::Object(_)));
	assert!(matches!(ast::parse("[1, 2]"), Value::Array(_)));
	assert!(matches!(ast::parse("null"), Value::Literal(_)));
	assert!(matches!(ast::parse(r#""text""#), Value::Literal(_)));
}

#[test]
fn roles_read_through_as_typed_nodes() {
	let Value::Object(object) = ast::parse(r#"{"name": "pulsars", "count": 3}"#) else {
		panic!("expected an object");
	};

	let members: Vec<_> = object.members().collect();
	assert_eq!(members.len(), 2);

	assert_eq!(
		members[0].key().map(|key| key_text(&key)).as_deref(),
		Some(r#""name""#)
	);
	assert!(matches!(members[0].value(), Some(Value::Literal(_))));
	assert_eq!(
		members[1].key().map(|key| key_text(&key)).as_deref(),
		Some(r#""count""#)
	);
}

#[test]
fn nesting_reads_through_the_category() {
	let Value::Object(object) = ast::parse(r#"{"items": [10, 20, 30]}"#) else {
		panic!("expected an object");
	};

	let member = object.members().next().expect("one member");
	let Some(Value::Array(array)) = member.value() else {
		panic!("expected the member's value to be an array");
	};

	assert_eq!(array.elements().count(), 3);
}

#[test]
fn trivia_does_not_disturb_role_resolution() {
	// Roles are resolved by kind and ordinal over the *significant* children, so the
	// whitespace interleaved as real tree nodes is skipped.
	let Value::Object(object) = ast::parse("{\n  \"a\" : 1 ,\n  \"b\" : 2\n}") else {
		panic!("expected an object");
	};

	let keys: Vec<_> = object
		.members()
		.map(|m| key_text(&m.key().expect("every member has a key")))
		.collect();
	assert_eq!(keys, [r#""a""#, r#""b""#]);
}

// ── Editing ──────────────────────────────────────────────────────────────────

#[test]
fn a_many_role_gets_singularized_collection_mutators() {
	// The role is named `members`, so the read accessor keeps the plural while the
	// single-item mutators take the singular: `push_member`, not `push_members`.
	let Value::Object(object) = ast::parse(r#"{"a": 1}"#) else {
		panic!("expected an object");
	};

	let added = ast::Member::parse(r#""b": 2"#).expect("a member parses standalone");
	assert!(object.push_member(&added));

	assert_eq!(object.members().count(), 2);
	assert!(
		document(&object).contains(r#""b": 2"#),
		"document after push: {}",
		document(&object)
	);
}

#[test]
fn edits_are_visible_through_every_handle_onto_the_tree() {
	// Typed nodes share one editor, so an edit through a child shows up when read
	// back through the parent — handles stay valid across the edit.
	let Value::Object(object) = ast::parse(r#"{"a": 1, "b": 2}"#) else {
		panic!("expected an object");
	};

	let first = object.members().next().expect("a first member");
	let key = first.key().expect("the first member has a key");
	assert!(key.set_value(r#""renamed""#));

	assert_eq!(
		object
			.members()
			.next()
			.and_then(|m| m.key())
			.map(|key| key_text(&key))
			.as_deref(),
		Some(r#""renamed""#)
	);
	assert!(document(&object).starts_with(r#"{"renamed": 1"#));
}

#[test]
fn edits_are_visible_across_threads() {
	let Value::Object(object) = ast::parse(r#"{"a": 1}"#) else {
		panic!("expected an object");
	};
	let worker = object.clone();

	std::thread::spawn(move || {
		let first = worker.members().next().expect("a first member");
		let key = first.key().expect("the first member has a key");
		assert!(key.set_value(r#""threaded""#));
	})
	.join()
	.expect("AST edit thread should finish");

	assert_eq!(document(&object), r#"{"threaded": 1}"#);
}

#[test]
fn removing_a_member_shifts_the_rest() {
	let Value::Object(object) = ast::parse(r#"{"a": 1, "b": 2, "c": 3}"#) else {
		panic!("expected an object");
	};

	assert!(object.remove_member(1));

	let keys: Vec<_> = object
		.members()
		.filter_map(|m| m.key())
		.map(|key| key_text(&key))
		.collect();
	assert_eq!(keys, [r#""a""#, r#""c""#]);
}

#[test]
fn an_edit_preserves_the_untouched_source_exactly() {
	// The editor rebuilds only the spine to the edit, so formatting elsewhere — here
	// the newlines and indentation — survives untouched.
	let source = "{\n  \"keep\": [1, 2],\n  \"change\": 0\n}";
	let Value::Object(object) = ast::parse(source) else {
		panic!("expected an object");
	};

	let second = object.members().nth(1).expect("a second member");
	let key = second.key().expect("the second member has a key");
	assert!(key.set_value(r#""changed""#));

	assert_eq!(
		document(&object),
		"{\n  \"keep\": [1, 2],\n  \"changed\": 0\n}"
	);
}
