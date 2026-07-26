mod hir {
	include!("../../../generated/json_hir.rs");
}

use hir::Member;

fn main() {
	let _ = Member::build(|member| member.key("first").key("second"));
}
