use pulsars_hir_builder::{category, lowering, Input, Lowering, Many, Nodes};
use pulsars_json::ast::{self, MemberRoles};

fn expect_many(_: Nodes<ast::Value, Many>) {}

fn value() -> Lowering {
	unreachable!()
}

fn main() {
	let _ = lowering("member", |member: Input<ast::Member>| {
		expect_many(member.value());
		category((value(),))
	});
}
