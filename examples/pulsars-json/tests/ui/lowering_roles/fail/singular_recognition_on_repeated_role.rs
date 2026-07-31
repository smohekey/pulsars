use pulsars_hir_builder::{exact, lowering, unit, Input};
use pulsars_json::ast::{self, ArrayRoles};

fn main() {
	let _ = lowering("array", |array: Input<ast::Array>| {
		array
			.elements()
			.recognize(exact("null"), unit)
	});
}
