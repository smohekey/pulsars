//! A contextual keyword falling back to its identifier, in a language that does not map
//! terminal ids.
//!
//! `TokenKind::from_terminal_id` defaults to `None`, and every hand-written
//! `#[derive(TokenKind)]` language without `#[terminal_id]` leaves it there. The parser
//! re-kinds a contextual keyword through that map, so it must treat the map as a
//! *refinement* and not a requirement — this is reachable on entirely valid input.

use pulsars_syntax::{Language, ParseTable, SyntaxKind};
use pulsars_syntax_builder::{
	alt, named_regex, named_token, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, pulsars_syntax::TokenKind)]
#[language(Ctx)]
pub enum CtxToken {
	#[literal("let")]
	Let,
	#[literal("from")]
	From,
	#[regex("[a-z]+")]
	Ident,
	#[regex(r"[ \t]+")]
	#[trivia]
	Ws,
	#[eof]
	Eof,
	#[error]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CtxSyntax {
	Root,
	Error,
}

impl SyntaxKind for CtxSyntax {
	type Language = Ctx;
	fn error() -> Self {
		CtxSyntax::Error
	}
	fn name(&self) -> &'static str {
		match self {
			CtxSyntax::Root => "root",
			CtxSyntax::Error => "Error",
		}
	}
}

#[derive(Debug)]
pub struct Ctx;

impl Language for Ctx {
	type TokenKind = CtxToken;
	type SyntaxKind = CtxSyntax;
}

fn ident() -> Terminal {
	terminal("Ident", || named_regex("Ident", "[a-z]+"))
}
/// Lexes as itself, but is accepted where an identifier is expected.
fn from_kw() -> Terminal {
	terminal("From", || named_token("From", "from").contextual(&ident()))
}
fn let_kw() -> Terminal {
	terminal("Let", || named_token("Let", "let"))
}
fn ws() -> Terminal {
	terminal("Ws", || trivia_regex("Ws", r"[ \t]+"))
}
fn binding() -> Rule {
	rule("binding", |_me| seq((&let_kw(), &ident())))
}
fn import() -> Rule {
	rule("import", |_me| seq((&from_kw(), &ident())))
}
fn root() -> Rule {
	rule("root", |_me| alt((&binding(), &import())))
}

fn table() -> ParseTable {
	Grammar::build((), |language| {
		language.name("ctx").root(root()).trivia(vec![ws()])
	})
	.expect("fully defined")
	.compile()
	.expect("LL(1)")
}

fn token_id(kind: CtxToken) -> usize {
	match kind {
		CtxToken::Let => 0,
		CtxToken::From => 1,
		CtxToken::Ident => 2,
		CtxToken::Ws => 3,
		CtxToken::Error => 4,
		CtxToken::Eof => unreachable!("eof is never lexed"),
	}
}

fn rule_kind(_rule: usize) -> CtxSyntax {
	CtxSyntax::Root
}

#[test]
fn a_contextual_keyword_falls_back_without_an_id_map() {
	let table = table();

	// `from` lexes as the keyword, but `let <ident>` needs an identifier, so the parser
	// re-kinds it. With no id map to re-kind *through*, it must keep the token as-is
	// rather than fail — asserting the map's presence here panicked on valid input.
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Ctx, _, _>(&table, "let from", token_id, rule_kind);

	assert_eq!(tree.text(), "let from");
	assert!(
		diagnostics.is_empty(),
		"`let from` is valid: {diagnostics:?}"
	);
}

#[test]
fn the_keyword_still_parses_in_its_own_position() {
	let table = table();
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Ctx, _, _>(&table, "from x", token_id, rule_kind);

	assert_eq!(tree.text(), "from x");
	assert!(diagnostics.is_empty(), "`from x` is valid: {diagnostics:?}");
}
