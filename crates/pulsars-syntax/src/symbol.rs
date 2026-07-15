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
/// [`ParseTable::terminal_names`]: crate::ParseTable
/// [`ParseTable::rule_names`]: crate::ParseTable
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Symbol {
	Terminal(usize),
	NonTerminal(usize),
}
