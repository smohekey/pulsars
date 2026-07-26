use std::{fs, path::Path};

use pulsars_hir_builder::{category, lowering, named, Input, Lowering, LoweringPlan};
use pulsars_json::ast::{self, MemberRoles, ObjectRoles};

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

fn generated_source() -> String {
	LoweringPlan::build((), |hir| hir.name("json-fixture").root(object()))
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
