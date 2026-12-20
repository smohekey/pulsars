/// A grammar symbol in a *normalized* production of a [`ParseTable`], identified
/// by index.
///
/// Terminals index into [`ParseTable::terminal_names`] and non-terminals into
/// [`ParseTable::rule_names`].  The empty production (`[]`) stands for ε, so
/// there is no explicit epsilon variant.
///
/// Tables are normally produced by `pulsars-syntax-builder`; this type is part
/// of the compiled-table representation it constructs and serializes.
///
/// [`ParseTable`]: crate::ParseTable
/// [`ParseTable::terminal_names`]: crate::ParseTable::terminal_names
/// [`ParseTable::rule_names`]: crate::ParseTable::rule_names
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Symbol {
	Terminal(usize),
	NonTerminal(usize),
	/// A **name slot**: a terminal position (indexing the table's `terminal_names`) that, in
	/// addition to that terminal, accepts a name-fallback keyword re-kinded to it — a reserved
	/// word usable as an identifier *here*, wherever the grammar declares the slot, without the
	/// global acceptance of a contextual keyword. Generalizes what was hardwired to the Pratt
	/// member led (`obj.class`).
	NameSlot(usize),
	/// Begin a grammar-named role at the current significant-token boundary.
	RoleStart(u32),
	/// End a grammar-named role at the current significant-token boundary.
	RoleEnd(u32),
}
