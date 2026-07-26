use pulsars_hir_builder::{lowering, Input};
use pulsars_json::ast::{self, ObjectRoles};

fn main() {
	let _ = lowering("object", |object: Input<ast::Object>| {
		object.members().text()
	});
}
