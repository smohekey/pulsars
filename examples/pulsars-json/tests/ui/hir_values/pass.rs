mod hir {
	use pulsars_json::ast as syntax;

	include!("../../generated/json_hir.rs");
}

use hir::{Member, Object, Value};

fn main() {
	let nested = Object::build(|object| object);
	let value = Value::object(nested);
	let member = Member::build(|member| member.value(value).key("answer"));
	let object = Object::build(|object| object.members([member]));

	assert_eq!(object.members()[0].key(), "answer");
}
