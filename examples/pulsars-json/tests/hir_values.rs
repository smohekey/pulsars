mod hir {
	include!("generated/json_hir.rs");
}

use hir::{HirField, HirTarget, Member, Object, Value, ValueVariant, HIR_NAME, HIR_SCHEMA};

fn object_with_key(key: &str) -> Object {
	let nested = Object::build(|object| object);
	let value = Value::object(nested);
	let member = Member::build(|member| member.value(value).key(key));
	Object::build(|object| object.members([member]))
}

#[test]
fn generated_values_have_the_intended_public_api() {
	let object = object_with_key("answer");
	let _: &hir::HirRoot = &object;

	assert_eq!(HIR_NAME, "json-fixture");
	assert_ne!(HIR_SCHEMA.as_bytes(), &[0; 32]);
	assert_eq!(HirTarget::Object.name(), "object");
	assert_eq!(HirField::MemberValue.name(), "value");
	assert_eq!(HirField::MemberValue.owner(), HirTarget::Member);

	let member = &object.members()[0];
	assert_eq!(member.key(), "answer");
	match member.value().variant() {
		ValueVariant::Object(nested) => assert!(nested.members().is_empty()),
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
