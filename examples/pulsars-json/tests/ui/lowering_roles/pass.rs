use pulsars_hir_builder::{Input, Many, Nodes, One, Tokens};
use pulsars_json::ast::{self, MemberRoles, ObjectRoles};

fn expect_members(_: Nodes<ast::Member, Many>) {}
fn expect_value_category(_: Nodes<ast::Value, One>) {}
fn expect_key_token(_: Tokens<One>) {}

fn projections(object: Input<ast::Object>, member: Input<ast::Member>) {
	expect_members(object.members());
	expect_value_category(member.value());
	expect_key_token(member.key());
}

fn main() {
	let _ = projections;
}
