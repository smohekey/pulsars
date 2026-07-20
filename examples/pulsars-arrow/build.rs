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
	adjacent, alt, infix, named, named_regex, named_token, node, opt, pratt, repeat, rule, seq,
	terminal, trivia_regex, Grammar, Language, Rule, Terminal, TriviaPolicy,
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

/// `s = Word adjacent()? Colon Word` — the same grammar with and without the
/// zero-width adjacency guard, so a test can show the guard is what rejects a gap
/// rather than anything in the token stream.
fn adjacency(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn colon() -> Terminal {
			terminal("Colon", || named_token("Colon", ":"))
		}
		let s = rule("s", move |_me| {
			if guarded {
				seq((&word(), &adjacent(), &colon(), &word()))
			} else {
				seq((&word(), &colon(), &word()))
			}
		});
		language
			.name("adjacency")
			.root(s)
			.trivia(vec![whitespace()])
	})
	.expect("the adjacency grammar is well-formed")
}

/// `stmt = From Word | Let Word` where `from` is a **contextual keyword**: it lexes as
/// itself but is accepted where an identifier is expected, so `let from` parses.
fn contextual_keyword() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn from_kw() -> Terminal {
			terminal("From", || named_token("From", "from").contextual(&word()))
		}
		fn let_kw() -> Terminal {
			terminal("Let", || named_token("Let", "let"))
		}
		fn binding() -> Rule {
			rule("binding", |_me| seq((&let_kw(), &word())))
		}
		fn import() -> Rule {
			rule("import", |_me| seq((&from_kw(), &word())))
		}
		fn stmt() -> Rule {
			rule("stmt", |_me| alt((&binding(), &import())))
		}
		language
			.name("contextual")
			.root(stmt())
			.trivia(vec![whitespace()])
	})
	.expect("the contextual grammar is well-formed")
}

/// `start = e e` over the same `(a)` / `(a) => b` conflict, without a Pratt rule in the
/// way. Two elements is the shape that makes error *containment* observable: a broken
/// first element must not force a reading onto the second.
fn mini_sequence() -> Language {
	Grammar::build((), |language| {
		fn ident() -> Terminal {
			terminal("Ident", || named_regex("Ident", "[a-z]+"))
		}
		fn lparen() -> Terminal {
			terminal("LParen", || named_token("LParen", "("))
		}
		fn rparen() -> Terminal {
			terminal("RParen", || named_token("RParen", ")"))
		}
		fn fat() -> Terminal {
			terminal("FatArrow", || named_token("FatArrow", "=>"))
		}
		fn e() -> Rule {
			rule("e", |_me| alt((&ident(), &group())))
		}
		fn group() -> Rule {
			rule("group", |_me| alt((&mini_arrow(), &paren())))
		}
		fn mini_arrow() -> Rule {
			rule("arrow", |_me| {
				seq((&lparen(), &ident(), &rparen(), &fat(), &e()))
			})
		}
		fn paren() -> Rule {
			rule("paren", |_me| seq((&lparen(), &e(), &rparen())))
		}
		fn start() -> Rule {
			rule("start", |_me| seq((&e(), &e())))
		}
		language
			.name("mini")
			.root(start())
			.trivia(vec![whitespace()])
	})
	.expect("the mini grammar is well-formed")
}

/// `doc = pinned ";"` where `pinned` is pinned to its own lexer mode: the rule closes
/// immediately before a token lexed in a *different* mode. Under a policy that places
/// trailing trivia, the close has to decide the split before the next token's mode is
/// known, which is the case that can re-lex a run and emit it twice.
fn mode_switch(policy: TriviaPolicy) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || {
				named_regex("Word", "[a-z]+").in_modes(["default", "inner"])
			})
		}
		fn semi() -> Terminal {
			// Default mode only, so the token after `pinned` closes needs a mode change.
			terminal("Semi", || named_token("Semi", ";").in_modes(["default"]))
		}
		fn pinned() -> Rule {
			let rule = rule("pinned", |_me| seq((&word(),)));
			rule.in_mode("inner");
			rule
		}
		fn doc() -> Rule {
			rule("doc", |_me| seq((&pinned(), &semi())))
		}
		language
			.name("modeswitch")
			.root(doc())
			.trivia_policy(policy)
			.trivia(vec![terminal("Ws", || {
				// Newlines included, so the split policy has a break to divide on.
				trivia_regex("Ws", r"[ \t\r\n]+").in_modes(["default", "inner"])
			})])
	})
	.expect("the mode-switch grammar is well-formed")
}

/// `doc = outer item*`, `outer = inner`, `inner = Word` — two nested closes at the same
/// point, so a run divided by the innermost close is seen again by its ancestors.
fn nested(policy: TriviaPolicy) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn inner() -> Rule {
			rule("inner", |_me| seq((&word(),)))
		}
		fn outer() -> Rule {
			rule("outer", |_me| seq((&inner(),)))
		}
		fn item() -> Rule {
			rule("item", |_me| seq((&word(),)))
		}
		fn doc() -> Rule {
			rule("doc", |_me| seq((&outer(), repeat(&item()))))
		}
		language
			.name("nested")
			.root(doc())
			.trivia_policy(policy)
			.trivia(vec![whitespace()])
	})
	.expect("the nested grammar is well-formed")
}

/// `doc = item*` with a line comment that stops before `\n` — so on a CRLF file the
/// comment token swallows the `\r` and the whitespace token begins with the `\n`,
/// putting the two halves of one break in two different lexed tokens.
fn crlf() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn comment() -> Terminal {
			terminal("Comment", || trivia_regex("Comment", "//[^\n]*"))
		}
		fn item() -> Rule {
			rule("item", |_me| seq((&word(),)))
		}
		fn doc() -> Rule {
			rule("doc", |_me| repeat(&item()))
		}
		language
			.name("crlf")
			.root(doc())
			.trivia_policy(TriviaPolicy::Trailing {
				split_at_newline: true,
			})
			.trivia(vec![whitespace(), comment()])
	})
	.expect("the crlf grammar is well-formed")
}

/// `doc = item*` whose whitespace includes the Unicode LINE and PARAGRAPH separators, so
/// a split policy has to recognise breaks that are not LF or CR — and a diagnostic can be
/// raised in the middle of a run.
fn unicode_breaks() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn item() -> Rule {
			rule("item", |_me| seq((&word(),)))
		}
		fn doc() -> Rule {
			rule("doc", |_me| repeat(&item()))
		}
		language
			.name("unicodebreaks")
			.root(doc())
			.trivia_policy(TriviaPolicy::Trailing {
				split_at_newline: true,
			})
			.trivia(vec![terminal("Ws", || {
				trivia_regex("Ws", "[ \\t\\r\\n\u{2028}\u{2029}]+")
			})])
	})
	.expect("the unicode-breaks grammar is well-formed")
}

/// `root = maybe item`, `maybe = opt("x")` — a nullable, non-transparent rule that can
/// close before any source has been consumed. Trivia at the very start of the input has
/// no preceding node to trail.
fn nullable() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn marker() -> Terminal {
			terminal("Marker", || named_token("Marker", "#"))
		}
		fn maybe() -> Rule {
			rule("maybe", |_me| opt(&marker()))
		}
		fn item() -> Rule {
			rule("item", |_me| seq((&word(),)))
		}
		fn root() -> Rule {
			rule("root", |_me| seq((&maybe(), &item())))
		}
		language
			.name("nullable")
			.root(root())
			.trivia_policy(TriviaPolicy::Trailing {
				split_at_newline: false,
			})
			.trivia(vec![whitespace()])
	})
	.expect("the nullable grammar is well-formed")
}

/// `doc = expr Semi`, `expr = pratt(Word, infix("+", binary))` under [`TriviaPolicy::Trailing`].
/// A Pratt product node opens *retroactively*, at a checkpoint before the operand it
/// encloses, so its open event replays at the offset where it closes. It has still spanned
/// source, and must take its trailing run like any other node.
fn pratt_trailing() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn plus() -> Terminal {
			terminal("Plus", || named_token("Plus", "+"))
		}
		fn semi() -> Terminal {
			terminal("Semi", || named_token("Semi", ";"))
		}
		fn binary() -> Rule {
			node("binary")
		}
		fn expr() -> Rule {
			rule("expr", |_me| {
				pratt(&word(), [infix(&plus(), &binary(), 5, 6)])
			})
		}
		fn doc() -> Rule {
			rule("doc", |_me| seq((&expr(), &semi())))
		}
		language
			.name("pratttrailing")
			.root(doc())
			.trivia_policy(TriviaPolicy::Trailing {
				split_at_newline: false,
			})
			.trivia(vec![whitespace()])
	})
	.expect("the pratt-trailing grammar is well-formed")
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

	for (language, stem) in [
		(adjacency(true), "adjacency_guarded"),
		(adjacency(false), "adjacency_plain"),
		(contextual_keyword(), "contextual"),
		(mini_sequence(), "mini_seq"),
		(
			mode_switch(TriviaPolicy::Trailing {
				split_at_newline: false,
			}),
			"mode_switch_trailing",
		),
		(
			mode_switch(TriviaPolicy::Trailing {
				split_at_newline: true,
			}),
			"mode_switch_split",
		),
		(
			nested(TriviaPolicy::Trailing {
				split_at_newline: true,
			}),
			"nested_split",
		),
		(crlf(), "crlf"),
		(unicode_breaks(), "unicode_breaks"),
		(nullable(), "nullable"),
		(pratt_trailing(), "pratt_trailing"),
	] {
		let source = language.generate().expect("LL(1)");
		fs::write(out.join(format!("{stem}.rs")), source).expect("write generated language");
	}

	println!("cargo::rerun-if-changed=build.rs");
}
