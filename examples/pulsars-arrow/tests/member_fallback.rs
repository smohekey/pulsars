//! The member-name keyword (`name_fallback`), exercised for the first time.
//!
//! `expr = pratt(atom, [member(Dot, Ident, member, 5)])`, `atom = Ident | Kw`. The reserved
//! word `Kw` is accepted as a member name — re-kinded to `Ident` — only when marked with
//! `name_fallback`, and the marked grammar is compared against the unmarked one so the
//! acceptance is attributable to the marking.
//!
//! This is a narrower acceptance than a contextual keyword (`tests/assertions.rs`), which is
//! accepted wherever an identifier is expected. Here it is scoped to the member led: `Kw`
//! becomes an identifier after a `.`, not at atom position.

use pulsars_syntax::ParseTable;

macro_rules! parsed {
	($module:path, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) = pulsars_syntax::parse::<lang::MemberFallback, _, _>(
			table,
			$source,
			lang::token_id,
			lang::rule_kind,
		);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn a_reserved_word_is_accepted_as_a_member_name_only_when_marked() {
	use pulsars_arrow::member_fallback::{marked, plain};

	let marked_table = marked::table();
	let plain_table = plain::table();

	// An ordinary identifier as the member name: fine either way.
	let (text, errors) = parsed!(marked, &marked_table, "a.b");
	assert_eq!(text, "a.b");
	assert_eq!(errors, 0, "an ordinary member name always parses");

	// The reserved word `kw` as the member name: accepted under the marking.
	let (text, errors) = parsed!(marked, &marked_table, "a.kw");
	assert_eq!(text, "a.kw");
	assert_eq!(
		errors, 0,
		"`.kw` is accepted where the keyword is marked as a member name"
	);

	// The identical `.kw` fails without the marking — so the marking is what accepts it.
	let (text, errors) = parsed!(plain, &plain_table, "a.kw");
	assert_eq!(text, "a.kw", "recovery stays lossless");
	assert!(
		errors > 0,
		"without the marking the reserved word is not a member name"
	);
}

#[test]
fn the_reserved_word_still_stands_at_atom_position() {
	// The marking scopes acceptance to the member led; it does not disturb the keyword where
	// the grammar already admits it as an atom.
	use pulsars_arrow::member_fallback::marked;

	let table = marked::table();

	let (text, errors) = parsed!(marked, &table, "kw");
	assert_eq!(text, "kw");
	assert_eq!(errors, 0, "the keyword still parses as its own atom");
}
