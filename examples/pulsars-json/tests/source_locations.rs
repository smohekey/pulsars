use pulsars_json::{
	ast::{self, roles, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::{AstNode, AstRole, SyntaxAnchor, SyntaxInsertion, SyntaxSchemaFingerprint};

fn member_anchor(index: u32) -> SyntaxAnchor {
	SyntaxAnchor::root().child(SyntaxRole::ObjectMembers.id(), index)
}

fn member_key_anchor(index: u32) -> SyntaxAnchor {
	member_anchor(index).child(SyntaxRole::MemberKey.id(), 0)
}

#[test]
fn generated_role_ids_and_rust_names_are_exact_and_canonical() {
	assert_eq!(SyntaxRole::ArrayElements.id().get(), 0);
	assert_eq!(SyntaxRole::KeyValue.id().get(), 1);
	assert_eq!(SyntaxRole::MemberKey.id().get(), 2);
	assert_eq!(SyntaxRole::MemberValue.id().get(), 3);
	assert_eq!(SyntaxRole::ObjectMembers.id().get(), 4);

	assert_eq!(<ast::Object as AstNode>::RUST_NAME, "Object");
	assert_eq!(<roles::MemberValue as AstRole>::RUST_NAME, "MemberValue");
	assert_eq!(
		<roles::MemberValue as AstRole>::ID,
		SyntaxRole::MemberValue.id()
	);
}

#[test]
fn trivia_changes_ranges_without_changing_logical_anchors() {
	let compact_source = r#"{"a":1,"b":2}"#;
	let formatted_source = "{\n  \"a\" : 1,\n  \"b\" : 2\n}";
	let compact_root = ast::parse(compact_source);
	let formatted_root = ast::parse(formatted_source);

	let compact = ast::source_locations(&compact_root, "compact");
	let formatted = ast::source_locations(&formatted_root, "formatted");
	assert_eq!(compact.schema(), SYNTAX_SCHEMA_FINGERPRINT);
	assert_eq!(formatted.schema(), SYNTAX_SCHEMA_FINGERPRINT);
	assert_eq!(compact.len(), formatted.len());

	let first_key = member_key_anchor(0);
	let second_member = member_anchor(1);
	let compact_key = compact
		.resolve(SYNTAX_SCHEMA_FINGERPRINT, &first_key)
		.unwrap()
		.unwrap();
	let formatted_key = formatted
		.resolve(SYNTAX_SCHEMA_FINGERPRINT, &first_key)
		.unwrap()
		.unwrap();
	assert_eq!(compact_key.source(), &"compact");
	assert_eq!(compact_key.range(), 1..4);
	let formatted_key_end = formatted_source.find("\"a\"").unwrap() + 3;
	assert_eq!(formatted_key.range(), 1..formatted_key_end);

	let compact_second = compact
		.resolve(SYNTAX_SCHEMA_FINGERPRINT, &second_member)
		.unwrap()
		.unwrap();
	let formatted_second = formatted
		.resolve(SYNTAX_SCHEMA_FINGERPRINT, &second_member)
		.unwrap()
		.unwrap();
	assert_ne!(compact_second.range(), formatted_second.range());
}

#[test]
fn absent_roles_are_absent_and_other_schemas_are_rejected() {
	let root = ast::parse(r#"{"only":1}"#);
	let locations = ast::source_locations(&root, 7_u32);

	assert!(locations
		.resolve(SYNTAX_SCHEMA_FINGERPRINT, &member_anchor(1))
		.unwrap()
		.is_none());
	assert!(locations
		.resolve(SyntaxSchemaFingerprint::new([0; 32]), &SyntaxAnchor::root())
		.is_err());
}

#[test]
fn repeated_roles_expose_the_append_boundary_after_the_last_item() {
	let root = ast::parse(r#"{"a":1,"b":2}"#);
	let locations = ast::source_locations(&root, "document");
	let insertion = SyntaxInsertion::new(SyntaxAnchor::root(), SyntaxRole::ObjectMembers.id(), 2);

	assert_eq!(
		locations
			.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
			.unwrap()
			.unwrap()
			.range(),
		12..12
	);
}

#[test]
fn empty_collections_expose_the_boundary_after_the_opening_delimiter() {
	for (source, role) in [
		("{}", SyntaxRole::ObjectMembers),
		("{  \n}", SyntaxRole::ObjectMembers),
		("[]", SyntaxRole::ArrayElements),
		("[\n  ]", SyntaxRole::ArrayElements),
	] {
		let root = ast::parse(source);
		let locations = ast::source_locations(&root, "document");
		let insertion = SyntaxInsertion::new(SyntaxAnchor::root(), role.id(), 0);

		assert_eq!(
			locations
				.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
				.unwrap()
				.unwrap()
				.range(),
			1..1,
			"empty collection insertion should immediately follow its opener in {source:?}"
		);
		assert!(
			locations
				.resolve_insertion(
					SYNTAX_SCHEMA_FINGERPRINT,
					&SyntaxInsertion::new(SyntaxAnchor::root(), role.id(), 1),
				)
				.unwrap()
				.is_none(),
			"an empty collection has no distinct append index"
		);
	}
}

#[test]
fn rebuilding_after_an_edit_does_not_mutate_the_older_snapshot() {
	let root = ast::parse(r#"{"a":1}"#);
	let before = ast::source_locations(&root, "document");
	let ast::Value::Object(object) = &root else {
		panic!("expected an object");
	};
	let member = object.members().next().expect("one member");
	let key_node = member.key().expect("the member has a key");
	assert!(key_node.set_value(r#""longer""#));

	let after = ast::source_locations(&root, "document");
	let key = member_key_anchor(0);
	assert_eq!(
		before
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &key)
			.unwrap()
			.unwrap()
			.range(),
		1..4
	);
	assert_eq!(
		after
			.resolve(SYNTAX_SCHEMA_FINGERPRINT, &key)
			.unwrap()
			.unwrap()
			.range(),
		1..9
	);
}

#[test]
fn missing_required_roles_resolve_to_parser_recorded_insertions() {
	let source = r#"{"answer":}"#;
	let root = ast::parse(source);
	let locations = ast::source_locations(&root, "document");
	let insertion = SyntaxInsertion::new(member_anchor(0), SyntaxRole::MemberValue.id(), 0);

	assert_eq!(
		locations
			.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
			.unwrap()
			.unwrap()
			.range(),
		10..10
	);

	let formatted_root = ast::parse(r#"{"answer":   }"#);
	let formatted = ast::source_locations(&formatted_root, "document");
	assert_eq!(
		formatted
			.resolve_insertion(SYNTAX_SCHEMA_FINGERPRINT, &insertion)
			.unwrap()
			.unwrap()
			.range(),
		10..10,
		"trivia after the significant boundary must not move the insertion"
	);
}
