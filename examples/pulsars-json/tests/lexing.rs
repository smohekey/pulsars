//! The lexer, on its own: longest-match and end of input.
//!
//! Moved from `crates/pulsars-syntax/tests/lexer.rs` when `#[derive(TokenKind)]` was
//! removed — a `Language` now comes only from `build.rs`, so the crate's own tests can no
//! longer define one. JSON exercises this better than the two-token toy it replaces:
//! numbers have optional fraction and exponent parts, so longest-match is load-bearing.

use pulsars_json::{token_id, Json, JsonToken};
use pulsars_syntax::{Cache, Source, TokenReader};

/// Every token, kind and text, straight from the reader — trivia included.
fn lex(source: &str) -> Vec<(JsonToken, String)> {
	let src = Source::from(source);
	let mut reader = TokenReader::<Json>::new(&src);
	let mut cache = Cache::<Json>::new();
	let mut out = Vec::new();
	while let Ok(Some(token)) = reader.next_in_mode(0, &mut cache) {
		out.push((token.kind(), token.value().to_owned()));
	}
	out
}

#[test]
fn a_token_takes_the_longest_match() {
	// `-1.5e10` is one Number, not `-1`, `.5`, `e10` — the regex takes everything it can.
	assert_eq!(
		lex("-1.5e10"),
		vec![(JsonToken::Number, "-1.5e10".to_owned())]
	);

	// And it stops where the match genuinely ends.
	assert_eq!(
		lex("[1,23]"),
		vec![
			(JsonToken::LBracket, "[".to_owned()),
			(JsonToken::Number, "1".to_owned()),
			(JsonToken::Comma, ",".to_owned()),
			(JsonToken::Number, "23".to_owned()),
			(JsonToken::RBracket, "]".to_owned()),
		]
	);
}

#[test]
fn a_string_takes_the_longest_match_without_running_past_its_quote() {
	// Two adjacent strings must not lex as one: the body is greedy but the closing quote
	// terminates it.
	assert_eq!(
		lex(r#""a""b""#),
		vec![
			(JsonToken::String, r#""a""#.to_owned()),
			(JsonToken::String, r#""b""#.to_owned()),
		]
	);
}

#[test]
fn empty_input_yields_no_tokens() {
	assert!(lex("").is_empty());
	assert!(pulsars_syntax::token_ids::<Json, _>("", 0, token_id).is_empty());
}

#[test]
fn trivia_is_lexed_and_kept() {
	// The reader returns trivia like any other token — it is the *parser* that skips it,
	// which is what makes the tree lossless.
	assert_eq!(
		lex(" 1"),
		vec![
			(JsonToken::Whitespace, " ".to_owned()),
			(JsonToken::Number, "1".to_owned()),
		]
	);
}
