//! The `adjacent()` zero-width assertion, end-to-end over real lexed source.
//!
//! Adjacency is a *byte-span* property, so it only has meaning on a real lexed parse
//! (not an id stream): the assertion succeeds only when the trivia gap before the guarded
//! token is empty. The grammar `s = Word adjacent() Colon Word` therefore accepts `a:b`
//! but not `a :b` — even though both lex to the identical `Word Colon Word` token stream
//! (the space is trivia). Removing the guard makes both parse, proving the guard is the
//! cause.

use pulsars_syntax::{Language, ParseTable, SyntaxKind};
use pulsars_syntax_builder::{
	adjacent, named_regex, named_token, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, pulsars_syntax::TokenKind)]
#[language(Adj)]
pub enum AdjToken {
	#[literal(":")]
	Colon,
	#[regex("[a-z]+")]
	Word,
	#[regex(r"[ \t]+")]
	#[trivia]
	Whitespace,
	#[eof]
	Eof,
	#[error]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdjSyntax {
	S,
	Error,
}

impl SyntaxKind for AdjSyntax {
	type Language = Adj;

	fn error() -> Self {
		AdjSyntax::Error
	}

	fn name(&self) -> &'static str {
		match self {
			AdjSyntax::S => "s",
			AdjSyntax::Error => "Error",
		}
	}
}

#[derive(Debug)]
pub struct Adj;

impl Language for Adj {
	type TokenKind = AdjToken;
	type SyntaxKind = AdjSyntax;
}

fn word() -> Terminal {
	terminal("Word", || named_regex("Word", "[a-z]+"))
}
fn colon() -> Terminal {
	terminal("Colon", || named_token("Colon", ":"))
}
fn ws() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t]+"))
}

/// `s = Word adjacent() Colon Word` — the colon must touch the first word.
fn s_adjacent() -> Rule {
	rule("s", |_| seq((&word(), &adjacent(), &colon(), &word())))
}
/// The same grammar without the guard: `s = Word Colon Word`.
fn s_plain() -> Rule {
	rule("s", |_| seq((&word(), &colon(), &word())))
}

fn table(root: fn() -> Rule) -> ParseTable {
	Grammar::build((), |language| {
		language.name("adj").root(root()).trivia(vec![ws()])
	})
	.expect("fully defined")
	.compile()
	.expect("LL(1)")
}

/// Map a lexed token kind to its builder terminal id by name, so the test is robust to
/// terminal ordering (the assertion terminal takes a column but is never lexed).
fn token_id_for(table: &ParseTable) -> impl Fn(AdjToken) -> usize + Copy + '_ {
	move |kind| {
		let name = match kind {
			AdjToken::Colon => "Colon",
			AdjToken::Word => "Word",
			AdjToken::Whitespace => "Whitespace",
			AdjToken::Eof => return usize::MAX,
			AdjToken::Error => return table.terminal_names.len(),
		};
		table
			.terminal_names
			.iter()
			.position(|n| n == name)
			.expect("terminal present")
	}
}

fn rule_kind(rule: usize) -> AdjSyntax {
	if rule == 0 {
		AdjSyntax::S
	} else {
		AdjSyntax::Error
	}
}

#[test]
fn adjacency_gates_the_colon() {
	let adj = table(s_adjacent);
	let plain = table(s_plain);
	let tid_adj = token_id_for(&adj);
	let tid_plain = token_id_for(&plain);

	// Adjacent colon: the guard holds (empty gap), clean lossless parse.
	let (tree, diags) = pulsars_syntax::parse::<Adj, _, _>(&adj, "a:b", tid_adj, rule_kind);
	assert_eq!(tree.text(), "a:b");
	assert_eq!(diags.len(), 0, "adjacent form should parse cleanly");

	// Spaced colon WITH the guard: the production dies at the non-empty gap; resilient
	// recovery still yields a lossless tree, but with a diagnostic.
	let (tree, diags) = pulsars_syntax::parse::<Adj, _, _>(&adj, "a :b", tid_adj, rule_kind);
	assert_eq!(tree.text(), "a :b", "recovery stays lossless");
	assert!(
		!diags.is_empty(),
		"a non-empty gap before the colon must fail the adjacency guard"
	);

	// The identical spaced input WITHOUT the guard parses cleanly — proving the guard,
	// not the token stream, is what rejects the gap.
	let (tree, diags) = pulsars_syntax::parse::<Adj, _, _>(&plain, "a :b", tid_plain, rule_kind);
	assert_eq!(tree.text(), "a :b");
	assert_eq!(diags.len(), 0, "without the guard the spaced form is fine");
}
