use pulsars_hir_builder::{lowering, syntax, Input};
use pulsars_json::ast::{self, MemberRoles};

fn main() {
	let _ = lowering("member", |member: Input<ast::Member>| {
		syntax(member.key())
	});
}
