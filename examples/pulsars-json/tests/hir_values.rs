mod hir {
	include!("generated/json_hir.rs");
}

use hir::{
	Document, ErrorDocument, HirField, HirTarget, Member, Object, UnknownValue, Value, ValueVariant,
	HIR_NAME, HIR_SCHEMA,
};
use pulsars_hir::{HirStep, Origin, Origins};
use pulsars_json::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_syntax::SyntaxAnchor;

fn object_with_key(key: &str) -> Object {
	let nested = Object::build(|object| object);
	let value = Value::object(nested);
	let member = Member::build(|member| member.value(value).key(key));
	Object::build(|object| object.members([member]))
}

#[test]
fn generated_values_have_the_intended_public_api() {
	let object = object_with_key("answer");
	let root = Document::object(object.clone());
	let _: &hir::HirRoot = &root;

	assert_eq!(HIR_NAME, "json-fixture");
	assert_ne!(HIR_SCHEMA.as_bytes(), &[0; 32]);
	assert_eq!(HirTarget::Object.name(), "object");
	assert_eq!(HirTarget::Object.id(), pulsars_hir::HirTargetId::new(3));
	assert_eq!(HirField::MemberValue.name(), "value");
	assert_eq!(HirField::MemberValue.id(), pulsars_hir::HirFieldId::new(1));
	assert_eq!(HirField::MemberValue.owner(), HirTarget::Member);
	let error_document = ErrorDocument::new();
	assert_eq!(
		Document::error_document(error_document),
		Document::ErrorDocument(ErrorDocument)
	);
	assert_ne!(
		root.content_id(),
		Document::error_document(error_document).content_id()
	);
	assert_eq!(
		error_document.content_id(),
		ErrorDocument::new().content_id()
	);
	let unknown = Value::unknown_value(UnknownValue::new());
	assert!(matches!(
		unknown.variant(),
		ValueVariant::UnknownValue(value)
			if value.content_id() == UnknownValue::new().content_id()
	));

	let member = &object.members()[0];
	assert_eq!(member.key(), "answer");
	match member.value().variant() {
		ValueVariant::Object(nested) => assert!(nested.members().is_empty()),
		ValueVariant::UnknownValue(value) => {
			assert_eq!(value, &UnknownValue::new());
			panic!("explicitly constructed object became an unknown value");
		}
	}
}

#[test]
fn content_ids_follow_semantic_values_not_allocations() {
	let first = object_with_key("answer");
	let same = object_with_key("answer");
	let changed = object_with_key("different");

	assert_eq!(first.content_id(), same.content_id());
	assert_ne!(first.content_id(), changed.content_id());
	assert_eq!(
		first.members()[0].content_id(),
		same.members()[0].content_id()
	);
	assert_eq!(
		first.members()[0].value().content_id(),
		same.members()[0].value().content_id()
	);
}

#[test]
fn generated_hir_paths_resolve_back_through_generated_syntax_anchors() {
	let root = ast::parse(r#"{"answer": 42}"#);
	let locations = ast::source_locations(&root, "fixture.json");
	let member_anchor = SyntaxAnchor::root().child(SyntaxRole::ObjectMembers.id(), 0);
	let key_anchor = member_anchor.clone().child(SyntaxRole::MemberKey.id(), 0);

	let key = Origins::new(
		HIR_SCHEMA,
		SYNTAX_SCHEMA_FINGERPRINT,
		Origin::direct(key_anchor.clone()),
	)
	.unwrap();
	let member = Origins::branch(
		HIR_SCHEMA,
		SYNTAX_SCHEMA_FINGERPRINT,
		Origin::direct(member_anchor),
		[(HirStep::new(HirField::MemberKey.id(), 0), key)],
	)
	.unwrap();
	let origins = Origins::branch(
		HIR_SCHEMA,
		SYNTAX_SCHEMA_FINGERPRINT,
		Origin::direct(SyntaxAnchor::root()),
		[(HirStep::new(HirField::ObjectMembers.id(), 0), member)],
	)
	.unwrap();

	let origin = origins.origin(&[
		HirStep::new(HirField::ObjectMembers.id(), 0),
		HirStep::new(HirField::MemberKey.id(), 0),
	]);
	assert_eq!(origin, &Origin::direct(key_anchor.clone()));
	assert_eq!(
		locations
			.resolve(origins.syntax_schema(), &key_anchor)
			.unwrap()
			.unwrap()
			.range(),
		1..9
	);
}
