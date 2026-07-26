use pulsars_hir_builder::{
	category, lowering, named, unit, Cardinality, FieldValue, Input, Lowering, LoweringPlan,
	TargetDefinition,
};
use pulsars_json::ast::{self, MemberRoles, ObjectRoles, Value};

fn document() -> Lowering {
	lowering("document", |_object: Input<ast::Object>| {
		category((object(),))
			.otherwise(error_document())
			.recover_with(error_document())
	})
}

fn error_document() -> Lowering {
	lowering("error-document", |_object: Input<ast::Object>| unit())
}

fn object() -> Lowering {
	lowering("object", |object: Input<ast::Object>| {
		named("members", object.members().lower_with(member())).propagate_failure()
	})
}

fn member() -> Lowering {
	lowering("member", |member: Input<ast::Member>| {
		named("key", member.key().text())
			.named("value", member.value().lower_with(value()))
			.propagate_failure()
	})
}

fn value() -> Lowering {
	lowering("value", |_value: Input<ast::Value>| {
		category((object(),))
			.otherwise(unknown_value())
			.recover_with(unknown_value())
	})
}

fn unknown_value() -> Lowering {
	lowering("unknown-value", |_value: Input<ast::Value>| unit())
}

#[test]
fn generated_roles_project_runtime_nodes_and_symbolic_inputs() {
	let Value::Object(parsed) = ast::parse(r#"{"answer": 42}"#) else {
		panic!("expected an object");
	};
	assert_eq!(ObjectRoles::members(&parsed).count(), 1);

	let hir = LoweringPlan::build((), |hir| hir.name("json-fixture").root(document())).unwrap();
	assert_eq!(
		hir
			.targets()
			.iter()
			.map(|target| target.name.as_str())
			.collect::<Vec<_>>(),
		[
			"document",
			"object",
			"error-document",
			"member",
			"value",
			"unknown-value",
		]
	);

	let (_, object) = hir.target("object").unwrap();
	assert_eq!(object.input_rust_name, "Object");
	let TargetDefinition::Product(product) = &object.definition else {
		panic!("object should be a product");
	};
	let fields = &product.fields;
	assert_eq!(fields[0].name, "members");
	assert_eq!(fields[0].cardinality, Cardinality::Many);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Target { role, role_rust_name, target }
			if role == "members"
				&& role_rust_name == "ObjectMembers"
				&& hir.targets()[target.0].name == "member"
	));

	let (_, member) = hir.target("member").unwrap();
	let TargetDefinition::Product(product) = &member.definition else {
		panic!("member should be a product");
	};
	let fields = &product.fields;
	assert_eq!(
		fields
			.iter()
			.map(|field| (field.name.as_str(), field.cardinality))
			.collect::<Vec<_>>(),
		[("key", Cardinality::One), ("value", Cardinality::One)]
	);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Text { role, role_rust_name }
			if role == "key" && role_rust_name == "MemberKey"
	));
}
