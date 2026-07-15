//! Smoke test: a tiny derived `Language` lexes a string end to end.
//!
//! This is a hand-written stand-in for what `pulsars-syntax-builder` will
//! eventually generate (the `XLanguage` / `XTokenKind` / `XTokenMode` impls).

use pulsars_syntax::{Cache, Language, Source, SyntaxKind, TokenKind, TokenReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, TokenKind)]
#[language(Calc)]
pub enum CalcToken {
	#[regex("[0-9]+")]
	Number,
	#[literal("+")]
	Plus,
	#[eof]
	Eof,
	#[error]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub enum CalcSyntax {
	Root,
	Error,
}

impl SyntaxKind for CalcSyntax {
	type Language = Calc;

	fn error() -> Self {
		CalcSyntax::Error
	}

	fn name(&self) -> &'static str {
		match self {
			CalcSyntax::Root => "Root",
			CalcSyntax::Error => "Error",
		}
	}
}

#[derive(Debug)]
pub struct Calc;

impl Language for Calc {
	type TokenKind = CalcToken;
	type SyntaxKind = CalcSyntax;
}

fn lex(input: &str) -> Vec<(CalcToken, String)> {
	let source = Source::from(input);
	let mut reader: TokenReader<Calc> = TokenReader::new(&source);
	let mut cache = Cache::new();

	let mut out = Vec::new();
	while let Some((_, token)) = reader.next(&mut cache).expect("lexing should not error") {
		out.push((token.kind(), token.value().to_owned()));
	}
	out
}

#[test]
fn lexes_numbers_and_plus_longest_match() {
	assert_eq!(
		lex("12+34"),
		vec![
			(CalcToken::Number, "12".to_owned()),
			(CalcToken::Plus, "+".to_owned()),
			(CalcToken::Number, "34".to_owned()),
		]
	);
}

#[test]
fn empty_input_yields_no_tokens() {
	assert_eq!(lex(""), Vec::new());
}

#[test]
fn source_rejects_invalid_utf8_bytes() {
	let error = Source::try_from_bytes(b"\xff").expect_err("invalid UTF-8 is rejected");

	assert_eq!(error.valid_up_to(), 0);
}
