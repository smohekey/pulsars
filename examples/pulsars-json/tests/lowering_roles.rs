use pulsars_hir_builder::{
	capture, category, exact, lowering, named, syntax, unit, AstNode, Cardinality, FieldValue, Input,
	Lowering, LoweringPlan, PatternElement, SequenceItem, TargetDefinition,
};
use pulsars_json::ast::{self, ArrayRoles, MemberRoles, ObjectRoles, Value};

fn document() -> Lowering {
	lowering("document", |_value: Input<ast::Value>| {
		category((reserved_array(), object()))
			.otherwise(unknown_document())
			.recover_with(error_document())
	})
}

fn error_document() -> Lowering {
	lowering("error-document", |_value: Input<ast::Value>| unit())
}

fn unknown_document() -> Lowering {
	lowering("unknown-document", |_value: Input<ast::Value>| unit())
}

fn reserved_array() -> Lowering {
	lowering("reserved-array", |array: Input<ast::Array>| {
		array.elements().match_sequence(
			(exact("null").commit(), capture::<ast::Object>()),
			|(captured_object,)| {
				named("object", captured_object.lower_with(object())).propagate_failure()
			},
		)
	})
}

fn object() -> Lowering {
	lowering("object", |object: Input<ast::Object>| {
		named("members", object.members().lower_with(member())).propagate_failure()
	})
}

fn member() -> Lowering {
	lowering("member", |member: Input<ast::Member>| {
		named("key", member.key().lower_with(key()))
			.named("value", member.value().lower_with(value()))
			.propagate_failure()
	})
}

fn key() -> Lowering {
	lowering("key", |key: Input<ast::Key>| syntax(key))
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
			"reserved-array",
			"object",
			"unknown-document",
			"error-document",
			"member",
			"key",
			"value",
			"unknown-value",
		]
	);

	let (_, reserved) = hir.target("reserved-array").unwrap();
	let recognition = reserved
		.recognition
		.as_ref()
		.expect("reserved array should have structural recognition");
	assert_eq!(recognition.role, "elements");
	let SequenceItem::Node { source_type, .. } = recognition.item else {
		panic!("array elements should be syntax nodes");
	};
	assert_eq!(source_type, ast::Value::AST_TYPE);
	let [PatternElement::Exact {
		spelling,
		commit: true,
	}, PatternElement::NodeCapture {
		capture: 0,
		source_type,
		cardinality: Cardinality::One,
		commit: false,
		..
	}] = &recognition.elements[..]
	else {
		panic!("unexpected reserved-array recognition pattern");
	};
	assert_eq!(spelling, "null");
	assert_eq!(*source_type, ast::Object::AST_TYPE);
	let TargetDefinition::Product(product) = &reserved.definition else {
		panic!("reserved array should be a product");
	};
	assert!(matches!(
		product.fields[0].value,
		FieldValue::CapturedTarget { capture: 0, target }
			if hir.targets()[target.0].name == "object"
	));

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
		FieldValue::Target { role, role_rust_name, target }
			if role == "key"
				&& role_rust_name == "MemberKey"
				&& hir.targets()[target.0].name == "key"
	));
	assert!(matches!(
		hir.target("key").unwrap().1.definition,
		TargetDefinition::Syntax
	));
}
