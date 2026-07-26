use pulsars_hir_builder::{lowering, Input};
use pulsars_json::ast::{self, MemberRoles};

fn main() {
	let _ = lowering("object", |object: Input<ast::Object>| object.key().text());
}
