use std::{fs, path::Path};

use pulsars_hir_builder::{
	capture, capture_many, category, exact, lowering, named, syntax, unit, Input, Lowering,
	LoweringPlan,
};
use pulsars_json::ast::{self, ArrayRoles, MemberRoles, ObjectRoles};

fn document() -> Lowering {
	lowering("document", |_value: Input<ast::Value>| {
		category((reserved_array(), captured_values(), object()))
			.otherwise(unknown_document())
			.recover_with(error_document())
	})
}

fn captured_values() -> Lowering {
	lowering("captured-values", |array: Input<ast::Array>| {
		array.elements().match_sequence(
			(exact("true").commit(), capture_many::<ast::Value>()),
			|(values,)| named("values", values.lower_with(value())).propagate_failure(),
		)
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
			.recover_with(recovered_value())
	})
}

fn recovered_value() -> Lowering {
	lowering("recovered-value", |value: Input<ast::Value>| syntax(value))
}

fn unknown_value() -> Lowering {
	lowering("unknown-value", |_value: Input<ast::Value>| unit())
}

fn generated_source() -> String {
	LoweringPlan::build((), |hir| hir.name("json-fixture").root(document()))
		.unwrap()
		.generate()
		.unwrap()
}

#[test]
fn generated_hir_matches_snapshot() {
	let snapshot = Path::new(env!("CARGO_MANIFEST_DIR"))
		.join("tests")
		.join("generated")
		.join("json_hir.rs");
	let generated = generated_source();

	if std::env::var_os("PULSARS_UPDATE_SNAPSHOTS").is_some() {
		fs::write(&snapshot, &generated).unwrap();
	}

	assert_eq!(fs::read_to_string(snapshot).unwrap(), generated);
}
