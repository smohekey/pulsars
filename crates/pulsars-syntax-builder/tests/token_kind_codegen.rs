//! The generated `TokenKind::is_trivia` — emitted only for grammars that declare trivia
//! terminals, so a green tree can classify its own trivia without a `ParseTable`.
//!
//! Also the only coverage of `generate()` at all: `format_source` falls back to the raw
//! token string when the generated code doesn't re-parse, so a malformed `quote!` in the
//! `impl TokenKind` block would otherwise go unnoticed. Every test here parses the output.

use pulsars_syntax_builder::{
	named_regex, named_token, repeat, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
};

fn number() -> Terminal {
	terminal("Number", || named_regex("Number", "[0-9]+"))
}
fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
}
fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t]+"))
}
fn newline() -> Terminal {
	terminal("Newline", || trivia_regex("Newline", r"[\n]+").breaking())
}
fn sum() -> Rule {
	rule("sum", |_me| {
		seq((&number(), repeat(seq((&plus(), &number())))))
	})
}

/// Generate the language, asserting the output is well-formed Rust before returning it.
///
/// Rule/terminal builders read an ambient grammar context, so `trivia` is a closure —
/// its terminals must be constructed inside `Grammar::build`.
fn generated(trivia: impl Fn() -> Vec<Terminal>) -> String {
	let source = Grammar::build((), |language| {
		language.name("calc").root(sum()).trivia(trivia())
	})
	.expect("fully defined")
	.generate()
	.expect("LL(1)");

	syn::parse_file(&source).expect("generated code should be valid Rust");

	source
}

#[test]
fn trivia_terminals_generate_an_is_trivia_override() {
	let source = generated(|| vec![whitespace()]);

	assert!(
		source.contains("fn is_trivia"),
		"expected an is_trivia override, got:\n{source}"
	);
	assert!(
		source.contains("::core::matches!(self, CalcToken::Whitespace)"),
		"expected Whitespace to be classified as trivia, got:\n{source}"
	);
}

#[test]
fn error_kinds_get_real_ids_so_a_recovered_parse_still_serializes() {
	// Error nodes and error tokens are ordinary members of a malformed parse's tree, so both
	// need an id of their own — sitting just past the real rules/terminals — in *both*
	// directions. Without the reverse arms they would serialize but not deserialize.
	let source = generated(|| vec![whitespace()]);

	for arm in [
		"CalcSyntax::Error => 1usize",
		"1usize => CalcSyntax::Error",
		"CalcToken::Error => 3usize",
		"3usize => CalcToken::Error",
	] {
		assert!(
			source.contains(arm),
			"expected `{arm}` in the generated id maps, got:\n{source}"
		);
	}

	// Eof is synthetic and never appears in a tree, so it has nothing to serialize.
	assert!(source.contains("CalcToken::Eof => return ::core::option::Option::None"));
}

#[test]
fn a_breaking_trivia_terminal_generates_an_is_breaking_override() {
	let source = generated(|| vec![whitespace(), newline()]);

	assert!(
		source.contains("fn is_breaking"),
		"expected an is_breaking override, got:\n{source}"
	);
	// Exactly Newline — an extra arm (e.g. if whitespace were breaking) would change this string.
	assert!(
		source.contains("::core::matches!(self, CalcToken::Newline)"),
		"expected only Newline to be classified as breaking, got:\n{source}"
	);
	// Both kinds are still trivia.
	assert!(
		source.contains("fn is_trivia"),
		"expected an is_trivia override, got:\n{source}"
	);
}

#[test]
fn a_grammar_without_breaking_trivia_falls_through_to_the_trait_default() {
	let source = generated(|| vec![whitespace()]);

	assert!(
		!source.contains("fn is_breaking"),
		"expected no is_breaking override, got:\n{source}"
	);
}

#[test]
fn a_grammar_without_trivia_falls_through_to_the_trait_default() {
	// No override at all, rather than one whose every arm is `false` — matching how
	// `forbidden_following` and `is_start_anchored` are emitted.
	let source = generated(Vec::new);

	assert!(
		!source.contains("fn is_trivia"),
		"expected no is_trivia override, got:\n{source}"
	);
}
