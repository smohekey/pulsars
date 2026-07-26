mod hir {
	use pulsars_json::ast as syntax;

	include!("../../../generated/json_hir.rs");
}

use hir::{Key, Member};

fn key() -> Key {
	unreachable!()
}

fn main() {
	let _ = Member::build(|member| member.key(key()).key(key()));
}
