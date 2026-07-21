use std::{fmt::Debug, hash::Hash};

use regex_automata::dfa::dense;

use crate::{Language, Source, TokenMode, TokenReader};

pub trait TokenKind: Copy + Debug + PartialEq + Hash {
	type Language: Language<TokenKind = Self>;
	type DefaultMode: TokenMode<Language = Self::Language>;

	fn eof() -> Self;

	/// The kind the lexer assigns to a run of input that no terminal matches, so
	/// lexing stays lossless. The parser treats it as garbage to skip-and-wrap.
	fn error() -> Self;

	/// A stable, human-readable name for this kind (e.g. `"Word"`). This is the string
	/// the type-erased layer reports for token cursors, mirroring
	/// [`SyntaxKind::name`](crate::SyntaxKind::name) for nodes.
	fn name(&self) -> &'static str;

	/// The DFA for lexer mode `mode` (0 is the default mode). A single-mode
	/// language only ever lexes in mode 0, so the default delegates to
	/// [`DefaultMode`](Self::DefaultMode); multi-mode languages override both
	/// this and [`mode_to_kind`](Self::mode_to_kind) (the builder generates them).
	fn mode_dfa(mode: usize) -> &'static dense::DFA<&'static [u32]> {
		debug_assert_eq!(mode, 0, "single-mode language lexed in a non-default mode");
		<Self::DefaultMode as TokenMode>::dfa()
	}

	/// The kind for the DFA pattern id `value`, matched in `mode`.
	fn mode_to_kind(mode: usize, value: u32) -> Self {
		debug_assert_eq!(mode, 0, "single-mode language lexed in a non-default mode");
		<Self::DefaultMode as TokenMode>::to_kind(value)
	}

	/// This kind's terminal id (the forward map; the same data as the generated free
	/// `token_id`). Used to serialize a green tree compactly.
	///
	/// `None` means this kind has no id in the language's parse table, and so cannot be
	/// serialized — [`serialize_tree`](crate::serialize_tree) reports a
	/// [`SerializeError`](crate::SerializeError) rather than writing a placeholder. The default
	/// is `None` because the ids are assigned when the *grammar* is compiled, not derivable
	/// from the enum: `#[derive(TokenKind)]` cannot know them, only the builder can generate
	/// this override.
	fn terminal_id(&self) -> Option<usize> {
		None
	}

	/// Inclusive byte ranges that must **not** immediately follow a token of this kind —
	/// a bounded negative lookahead. Empty for almost every kind; JS `?.` (optional
	/// chaining) uses it to forbid a following digit, so `a?.5` lexes `?` then `.5` (a
	/// conditional) rather than `?.` then `5`. The lexer vetoes a longest match whose
	/// next byte falls in this set and retries for a shorter match. The builder generates
	/// the override for languages that need it.
	fn forbidden_following(&self) -> &'static [(u8, u8)] {
		&[]
	}

	/// Whether a token of this kind may only match at **byte offset 0** of the source — a
	/// start-of-input anchor. False for almost every kind; the `#!` hashbang comment (§12.5)
	/// uses it (it is only a hashbang at the very start). The lexer vetoes a match of this kind
	/// when the token does not begin at offset 0. The builder generates the override for
	/// languages that need it.
	fn is_start_anchored(&self) -> bool {
		false
	}

	/// Whether this kind is trivia (whitespace / comments): lexed and kept in the tree, but
	/// never fed to the parser. Mirrors [`ParseTable::is_trivia`](crate::ParseTable::is_trivia),
	/// keyed on the kind rather than the terminal id, so a green tree is self-describing and
	/// [`strip_trivia`](crate::strip_trivia) needs no parse table. False for almost every kind;
	/// the builder generates the override for languages that declare trivia terminals.
	fn is_trivia(&self) -> bool {
		false
	}

	/// Whether this trivia kind is **breaking**: it carries a boundary. A node close places
	/// trailing trivia up to and including a breaking token, and a zero-width break guard
	/// treats it as a break — the single grammar-declared notion of a break, so placement and
	/// parsing cannot disagree about one. False for almost every kind; the builder generates
	/// the override for languages that declare a breaking trivia terminal. Only meaningful
	/// when [`is_trivia`](Self::is_trivia) is also true.
	fn is_breaking(&self) -> bool {
		false
	}

	/// The token kind for terminal id `id` — the inverse of the generated `token_id`. Used
	/// to re-kind a contextual keyword that the parser accepted as its identifier fallback
	/// (`const from = 1`), so a keyword used as a name surfaces as an identifier token in
	/// the tree, and to rebuild a green tree from its serialized form.
	///
	/// `None` for an id this language has no kind for — a blob written for a different
	/// language, or a corrupt one. Returning `None` rather than [`error`](Self::error) is what
	/// lets [`deserialize_tree`](crate::deserialize_tree) reject such input instead of
	/// silently decoding it into a tree of error nodes. See [`terminal_id`](Self::terminal_id)
	/// for why the default is `None`.
	fn from_terminal_id(_id: usize) -> Option<Self>
	where
		Self: Sized,
	{
		None
	}

	fn reader<'source>(source: &'source Source<'source>) -> TokenReader<'source, Self::Language>
	where
		Self: Sized,
	{
		TokenReader::new(source)
	}
}
