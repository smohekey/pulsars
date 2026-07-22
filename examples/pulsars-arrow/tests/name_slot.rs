//! A name-fallback keyword accepted at a `name_slot` in a plain production — *not* the Pratt
//! member led (A8). This is what the old design could not do: the fallback was hardwired to the
//! member led, so a reserved word could only stand in as a name after a pratt `.`.
//!
//! `root = obj Dot (name_slot(Ident) | Ident)`, `obj = Ident | Kw`, `Kw = kw.name_fallback(Ident)`.
//! With the slot, `a . kw` accepts `kw` re-kinded to `Ident`; without it (a plain `Ident`
//! position), the identical input fails — so it is the slot that admits the keyword here, and the
//! acceptance stays scoped to declared positions (unlike a contextual keyword, which is global).

use pulsars_syntax::ParseTable;

macro_rules! parsed {
	($module:path, $marker:ident, $table:expr, $source:expr) => {{
		use $module as lang;
		let table: &ParseTable = $table;
		let (tree, diagnostics) =
			pulsars_syntax::parse::<lang::$marker, _, _>(table, $source, lang::token_id, lang::rule_kind);
		(tree.text().to_string(), diagnostics.len())
	}};
}

#[test]
fn a_name_slot_admits_a_keyword_at_a_non_led_position() {
	use pulsars_arrow::name_slot::{plain, slot};

	let slot_table = slot::table();
	let plain_table = plain::table();

	// An ordinary identifier as the name: fine either way.
	let (text, errors) = parsed!(slot, NameSlot, &slot_table, "a.b");
	assert_eq!(text, "a.b");
	assert_eq!(errors, 0, "an ordinary name always parses");

	// The reserved word `kw` as the name, at the slot: accepted, re-kinded.
	let (text, errors) = parsed!(slot, NameSlot, &slot_table, "a.kw");
	assert_eq!(text, "a.kw");
	assert_eq!(
		errors, 0,
		"`.kw` is accepted at a name slot outside the member led"
	);

	// The identical `.kw` at a plain identifier position (no slot) fails — so it is the slot,
	// not the token stream, that admits the keyword.
	let (text, errors) = parsed!(plain, NameSlot, &plain_table, "a.kw");
	assert_eq!(text, "a.kw", "recovery stays lossless");
	assert!(
		errors > 0,
		"without the slot the reserved word is not a name"
	);

	// The keyword also still works as its own atom (`obj = Ident | Kw`) — the fallback is
	// additive, scoped to the slot, not a global re-kinding.
	let (text, errors) = parsed!(slot, NameSlot, &slot_table, "kw.b");
	assert_eq!(text, "kw.b");
	assert_eq!(errors, 0, "the keyword still stands as itself elsewhere");
}
