//! Scoped lexer modes: a rule is either **pinned** to a mode (`Rule::in_mode`) — it
//! switches the active mode on entry — or **inherits** its caller's mode. This exercises
//! the compile-time machinery: the pinned/inherited `lex_mode` assignment and the static
//! soundness check (every terminal a rule needs must be lexable in every mode its body
//! runs in). End-to-end multi-mode *lexing* is exercised by the `excess-syntax` crate,
//! whose Sarsen grammar parses multi-line parenthesised expressions through a pinned
//! `expr` mode.

use pulsars_syntax::INHERIT_MODE;
use pulsars_syntax_builder::{
	alt, infix, named_regex, named_token, node, pratt, repeat, rule, seq, terminal, trivia_regex,
	Grammar, LanguageError, Rule, Terminal,
};

// Terminals. The expression tokens live in *both* the default and the `expr` mode; the
// `newline` lives only in the default mode (so inside `expr` it is not even lexable — it
// becomes whitespace there).
fn word() -> Terminal {
	terminal("word", || {
		named_regex("word", "[a-z]+").in_modes(["default", "expr"])
	})
}
fn plus() -> Terminal {
	terminal("plus", || {
		named_token("plus", "+").in_modes(["default", "expr"])
	})
}
fn lparen() -> Terminal {
	terminal("lparen", || {
		named_token("lparen", "(").in_modes(["default", "expr"])
	})
}
fn rparen() -> Terminal {
	terminal("rparen", || {
		named_token("rparen", ")").in_modes(["default", "expr"])
	})
}
fn newline() -> Terminal {
	terminal("newline", || named_regex("newline", "\n"))
}
fn ws_default() -> Terminal {
	terminal("ws", || trivia_regex("ws", "[ \\t]+"))
}
fn ws_expr() -> Terminal {
	terminal("ws_expr", || {
		trivia_regex("ws_expr", "[ \\t\\n]+").in_modes(["expr"])
	})
}

fn binary() -> Rule {
	node("binary")
}
fn atom() -> Rule {
	rule("atom", |_| alt((&word(), &group())))
}
fn expr() -> Rule {
	rule("expr", |_| {
		pratt(&atom(), [infix(&plus(), &binary(), 1, 2)])
	})
}
fn group() -> Rule {
	rule("group", |_| seq((&lparen(), &expr(), &rparen())))
}
/// A document: newline-separated groups. `newline` is significant here (default mode).
fn document() -> Rule {
	rule("document", |_| repeat(alt((&newline(), &group()))))
}

fn id(names: &[String], name: &str) -> usize {
	names.iter().position(|n| n == name).unwrap()
}

#[test]
fn pin_switches_mode_and_neighbours_inherit() {
	// `expr` is pinned to a newline-insensitive `expr` mode; every rule reachable only
	// through it (or shared with the default context) inherits.
	let table = Grammar::build((), |language| {
		expr().in_mode("expr");
		language
			.name("modes")
			.root(document())
			.trivia(vec![ws_default(), ws_expr()])
	})
	.expect("well-formed")
	.compile()
	.expect("mode-sound + LL(1)");

	// mode indices: default = 0 (always), expr = 1 (first-seen from the `in_modes`).
	let expr_mode = 1;
	assert_eq!(
		table.lex_mode(id(&table.rule_names, "expr")),
		expr_mode,
		"the pinned rule carries its mode"
	);
	assert_eq!(
		table.lex_mode(id(&table.rule_names, "document")),
		INHERIT_MODE,
		"the root inherits (it is not pinned)"
	);
	assert_eq!(
		table.lex_mode(id(&table.rule_names, "atom")),
		INHERIT_MODE,
		"a rule reached only through the pinned rule still inherits — it lexes in whatever \
		 mode it is entered in"
	);
	assert_eq!(
		table.lex_mode(id(&table.rule_names, "group")),
		INHERIT_MODE,
		"a rule shared between the default and expr contexts inherits both"
	);
}

#[test]
fn pinning_an_unknown_mode_is_rejected() {
	let result = Grammar::build((), |language| {
		document().in_mode("ghost"); // no terminal declares a `ghost` mode
		language
			.name("modes")
			.root(document())
			.trivia(vec![ws_default(), ws_expr()])
	})
	.expect("well-formed")
	.compile();

	match result {
		Err(LanguageError::UnknownMode(pins)) => {
			assert!(pins.iter().any(|p| p.contains("ghost")), "{pins:?}");
		}
		Err(other) => panic!("expected UnknownMode, got {other:?}"),
		Ok(_) => panic!("expected UnknownMode, got Ok"),
	}
}

#[test]
fn a_terminal_missing_from_a_reachable_mode_is_rejected() {
	// `stray` lives only in the default mode, but `atom` (reached inside the pinned
	// `expr`/`expr` mode) references it — so it can be demanded in a mode where it cannot
	// be lexed. The static check must catch this.
	fn stray() -> Terminal {
		terminal("stray", || named_token("stray", "@")) // default mode only
	}
	fn atom2() -> Rule {
		rule("atom2", |_| alt((&word(), &stray())))
	}
	fn expr2() -> Rule {
		rule("expr2", |_| {
			pratt(&atom2(), [infix(&plus(), &binary(), 1, 2)])
		})
	}
	fn group2() -> Rule {
		rule("group2", |_| seq((&lparen(), &expr2(), &rparen())))
	}
	fn document2() -> Rule {
		rule("document2", |_| repeat(alt((&newline(), &group2()))))
	}

	let result = Grammar::build((), |language| {
		expr2().in_mode("expr");
		language
			.name("modes")
			.root(document2())
			.trivia(vec![ws_default(), ws_expr()])
	})
	.expect("well-formed")
	.compile();

	match result {
		Err(LanguageError::ModeMismatch(errors)) => {
			assert!(
				errors
					.iter()
					.any(|e| e.contains("stray") && e.contains("expr")),
				"expected a stray/expr mismatch, got {errors:?}"
			);
		}
		Err(other) => panic!("expected ModeMismatch, got {other:?}"),
		Ok(_) => panic!("expected ModeMismatch, got Ok"),
	}
}
