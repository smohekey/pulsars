use pulsars_hir_builder::{capture, lowering, unit, Input};
use pulsars_json::ast::{self, ArrayRoles};

fn main() {
	let _ = lowering("invalid", |array: Input<ast::Array>| {
		array
			.elements()
			.match_sequence((capture::<ast::Member>(),), |(_member,)| unit())
	});
}
