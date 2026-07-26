use pulsars_hir_builder::{
	category, lowering, named, Cardinality, FieldValue, Input, Lowering, LoweringPlan,
	TargetDefinition,
};
use pulsars_json::ast::{self, MemberRoles, ObjectRoles, Value};

fn object() -> Lowering {
	lowering("object", |object: Input<ast::Object>| {
		named("members", object.members().lower_with(member()))
	})
}

fn member() -> Lowering {
	lowering("member", |member: Input<ast::Member>| {
		named("key", member.key().text()).named("value", member.value().lower_with(value()))
	})
}

fn value() -> Lowering {
	lowering("value", |_value: Input<ast::Value>| category((object(),)))
}

#[test]
fn generated_roles_project_runtime_nodes_and_symbolic_inputs() {
	let Value::Object(parsed) = ast::parse(r#"{"answer": 42}"#) else {
		panic!("expected an object");
	};
	assert_eq!(ObjectRoles::members(&parsed).count(), 1);

	let hir = LoweringPlan::build((), |hir| hir.name("json-fixture").root(object())).unwrap();
	assert_eq!(
		hir
			.targets()
			.iter()
			.map(|target| target.name.as_str())
			.collect::<Vec<_>>(),
		["object", "member", "value"]
	);

	let (_, object) = hir.target("object").unwrap();
	let TargetDefinition::Product(fields) = &object.definition else {
		panic!("object should be a product");
	};
	assert_eq!(fields[0].name, "members");
	assert_eq!(fields[0].cardinality, Cardinality::Many);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Target { role, target }
			if role == "members" && hir.targets()[target.0].name == "member"
	));

	let (_, member) = hir.target("member").unwrap();
	let TargetDefinition::Product(fields) = &member.definition else {
		panic!("member should be a product");
	};
	assert_eq!(
		fields
			.iter()
			.map(|field| (field.name.as_str(), field.cardinality))
			.collect::<Vec<_>>(),
		[("key", Cardinality::One), ("value", Cardinality::One)]
	);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Text { role } if role == "key"
	));
}
