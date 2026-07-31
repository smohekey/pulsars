use pulsars_hir_builder::{
	capture, exact, named, unit, Input, Lowering, Many, Nodes, One,
};
use pulsars_json::ast::{self, ArrayRoles, KeyRoles, MemberRoles, ObjectRoles};

fn expect_members(_: Nodes<ast::Member, Many>) {}
fn expect_value_category(_: Nodes<ast::Value, One>) {}
fn expect_key_node(_: Nodes<ast::Key, One>) {}

fn object() -> Lowering {
	unreachable!()
}

fn projections(object: Input<ast::Object>, member: Input<ast::Member>) {
	expect_members(object.members());
	expect_value_category(member.value());
	expect_key_node(member.key());
}

fn recognition(array: Input<ast::Array>) {
	let _ = array.elements().match_sequence(
		(exact("null").commit(), capture::<ast::Object>()),
		|(object_capture,)| named("object", object_capture.lower_with(object())),
	);
}

fn singular_recognition(key: Input<ast::Key>) {
	let _ = key.value().recognize(exact("\"member\""), unit);
}

fn main() {
	let _ = projections;
	let _ = recognition;
	let _ = singular_recognition;
}
