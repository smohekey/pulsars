//! Pins the generated front-end: an unintended change to the code generator fails
//! here rather than silently altering every language built with it.
//!
//! Reads the generated files through `OUT_DIR` — the ones cargo built for *this* test —
//! rather than searching `target/`. Several build fingerprints coexist there (one per
//! feature set, profile and rustc wrapper), so a glob can pick a different one between
//! runs and report a difference that is not there, or miss one that is.

const LANGUAGE: &str = include_str!(concat!(env!("OUT_DIR"), "/arithmetic.rs"));
const AST: &str = include_str!(concat!(env!("OUT_DIR"), "/arithmetic_ast.rs"));

/// FNV-1a, hand-rolled: `DefaultHasher` is explicitly not stable across Rust releases,
/// and a pinned digest has to survive a toolchain upgrade to mean anything.
fn digest(source: &str) -> String {
	let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
	for byte in source.as_bytes() {
		hash ^= u64::from(*byte);
		hash = hash.wrapping_mul(0x1000_0000_01b3);
	}
	format!("{hash:016x}")
}

fn check(name: &str, source: &str, expected: &str) {
	let actual = digest(source);
	assert_eq!(
		actual, expected,
		"generated {name} changed ({} bytes).\n  expected {expected}\n  actual   {actual}\n		 If the change was intended, update the constant; if not, the code generator \
		 regressed.",
		source.len()
	);
}

#[test]
fn the_generated_language_is_unchanged() {
	check("arithmetic.rs", LANGUAGE, "44c0e5887679ca7e");
}

#[test]
fn the_generated_ast_is_unchanged() {
	check("arithmetic_ast.rs", AST, "13202d49a34e38c5");
}
