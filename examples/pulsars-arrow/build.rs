//! Build script for the **forking** example: a grammar that is deliberately *not*
//! LL(1), and relies on `generate` compiling conflicts rather than rejecting them.
//!
//! The conflict is the classic one, reduced to its bones:
//!
//! ```text
//! arrow = "(" ident ")" "=>" expr
//! paren = "(" expr ")"
//! ```
//!
//! `(a)` and `(a) => b` are byte-identical until the `=>` arrives, or the input ends.
//! One token of lookahead at `(` cannot choose, so no LL(1) table exists — `is_ll1` is
//! false here, and `tests/forking.rs` asserts that it is. The forking
//! driver explores both readings in lockstep and keeps whichever survives.
//!
//! The extra twist is *where* the conflict sits: inside the Pratt rule's atom. The fork
//! therefore happens mid-climb, on the fork thread's own stack — the interaction most
//! likely to break quietly, and the reason this example exists.
//!
//! Unlike `pulsars-json` and `pulsars-arithmetic`, this is a **fixture rather than a
//! tutorial**: it is here to keep the forking code path honest, not to teach the
//! builder. Read the other two first.

use std::{env, fs, path::Path};

use pulsars_syntax_builder::{
	alt, infix, named, named_regex, named_token, node, pratt, repeat, rule, seq, terminal,
	trivia_regex, Grammar, Language, Rule, Terminal, TriviaPolicy,
};

fn number() -> Terminal {
	terminal("Number", || named_regex("Number", "[0-9]+"))
}
fn ident() -> Terminal {
	terminal("Ident", || named_regex("Ident", "[A-Za-z_][A-Za-z0-9_]*"))
}
fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t\r\n]+"))
}
fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
}
fn fat_arrow() -> Terminal {
	terminal("FatArrow", || named_token("FatArrow", "=>"))
}
fn lparen() -> Terminal {
	terminal("LParen", || named_token("LParen", "("))
}
fn rparen() -> Terminal {
	terminal("RParen", || named_token("RParen", ")"))
}

fn primary() -> Rule {
	rule("primary", |_me| alt((&number(), &ident(), &group())))
}

/// The conflict: both alternatives begin with `(`.
fn group() -> Rule {
	rule("group", |_me| alt((&arrow(), &paren())))
}

fn arrow() -> Rule {
	rule("arrow", |_me| {
		seq((
			&lparen(),
			named("parameter", &ident()),
			&rparen(),
			&fat_arrow(),
			named("body", &expr()),
		))
	})
}

fn paren() -> Rule {
	rule("paren", |_me| seq((&lparen(), &expr(), &rparen())))
}

/// The Pratt product kind (bodyless — the climb fills it in).
fn binary() -> Rule {
	node("binary")
}

fn expr() -> Rule {
	rule("expr", |_me| {
		pratt(&primary(), [infix(&plus(), &binary(), 5, 6)])
	})
}

fn arrow_language() -> Language {
	Grammar::build((), |language| {
		language
			.name("arrow")
			.root(expr())
			.trivia(vec![whitespace()])
	})
	.expect("the arrow grammar is well-formed (though not LL(1))")
}

/// A minimal `item*` grammar, generated once per [`TriviaPolicy`], so the three can be
/// compared on identical input. Only the policy differs between them.
fn items(policy: TriviaPolicy) -> Language {
	Grammar::build((), |language| {
		fn item() -> Rule {
			rule("item", |_me| {
				seq((&terminal("Ident", || named_regex("Ident", "[a-z]+")),))
			})
		}
		fn doc() -> Rule {
			rule("doc", |_me| repeat(&item()))
		}
		language
			.name("items")
			.root(doc())
			.trivia_policy(policy)
			.trivia(vec![whitespace()])
	})
	.expect("the items grammar is well-formed")
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	// One language per trivia policy — the tests compare where a line break lands.
	for (policy, stem) in [
		(
			TriviaPolicy::Leading {
				split_at_newline: false,
			},
			"items_leading",
		),
		(
			TriviaPolicy::Trailing {
				split_at_newline: false,
			},
			"items_trailing",
		),
		(
			TriviaPolicy::Leading {
				split_at_newline: true,
			},
			"items_leading_split",
		),
		(
			TriviaPolicy::Trailing {
				split_at_newline: true,
			},
			"items_trailing_split",
		),
	] {
		// Each is `include!`d into its own module, so identical type names do not collide.
		let source = items(policy).generate().expect("LL(1)");
		fs::write(out.join(format!("{stem}.rs")), source).expect("write generated language");
	}

	// The same `generate` the LL(1) examples call: it compiles conflicts rather than
	// rejecting them, so a grammar that needs forking needs no special entry point.
	let source = arrow_language()
		.generate()
		.expect("the arrow grammar compiles");
	fs::write(out.join("arrow.rs"), source).expect("write generated language");

	let ast = arrow_language().generate_ast();
	fs::write(out.join("arrow_ast.rs"), ast).expect("write generated AST");

	println!("cargo::rerun-if-changed=build.rs");
}
