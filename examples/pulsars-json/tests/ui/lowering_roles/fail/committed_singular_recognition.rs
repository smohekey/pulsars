use pulsars_hir_builder::{exact, lowering, unit, Input};
use pulsars_json::ast::{self, KeyRoles};

fn main() {
	let _ = lowering("key", |key: Input<ast::Key>| {
		key.value()
			.recognize(exact("\"member\"").commit(), unit)
	});
}
