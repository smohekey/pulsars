use regex_automata::dfa::dense;

use crate::Language;

pub trait TokenMode {
	type Language: Language + ?Sized;

	fn dfa() -> &'static dense::DFA<&'static [u32]>;
	fn to_kind(value: u32) -> <Self::Language as Language>::TokenKind;
}
