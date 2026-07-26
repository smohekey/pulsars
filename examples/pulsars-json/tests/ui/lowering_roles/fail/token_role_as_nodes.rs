use pulsars_hir_builder::{lowering, Input, Lowering};
use pulsars_json::ast::{self, MemberRoles};

fn value() -> Lowering {
	unreachable!()
}

fn main() {
	let _ = lowering("member", |member: Input<ast::Member>| {
		member.key().lower_with(value())
	});
}
