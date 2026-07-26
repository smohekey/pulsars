mod hir {
	use pulsars_json::ast as syntax;

	include!("../../generated/json_hir.rs");
}

use hir::{Document, Member, Object, Value};

fn main() {
	let root = pulsars_json::ast::parse(r#"{"answer": {}}"#);
	let (lowered, diagnostics) = hir::lower(&root);
	assert!(diagnostics.is_empty());
	let Document::Object(lowered_object) = lowered.into_value() else {
		panic!("expected object");
	};
	let key = lowered_object.members()[0].key().clone();
	let nested = Object::build(|object| object);
	let value = Value::object(nested);
	let member = Member::build(|member| member.value(value).key(key));
	let object = Object::build(|object| object.members([member]));

	assert_eq!(object.members().len(), 1);
}
