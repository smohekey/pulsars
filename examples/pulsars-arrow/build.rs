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
	adjacent, adjacent_gap, alt, any, assert, break_before, cast, infix, infix_seq, member,
	name_slot, named, named_regex, named_token, no_break_before, node, not, not_followed_by_one_of,
	not_when_followed_by, opt, opt_greedy, optional_index, postfix, postfix_guarded,
	postfix_no_break, pratt, repeat, rule, seq, terminal, token_in, trivia_regex, Grammar, Language,
	Rule, Terminal, TriviaPolicy,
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
/// Spaces and tabs — a non-breaking trivia kind, for grammars that split whitespace so a
/// separate line-break kind can carry the boundary.
fn spaces() -> Terminal {
	terminal("Ws", || trivia_regex("Ws", r"[ \t]+"))
}
/// ASCII line breaks — a **breaking** trivia kind: the grammar's boundary marker.
fn line_break() -> Terminal {
	terminal("Newline", || trivia_regex("Newline", r"[\r\n]+").breaking())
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

/// The greedy-optional shape, stripped of any one language: a `;` is *both* a statement
/// terminator and a standalone (empty) statement, so at every `;` a `word` statement's
/// `opt(;)` conflicts with starting a fresh empty statement. That conflict is `[[Semi], []]`
/// with `Semi ∈ FOLLOW`:
///
/// ```text
/// doc        = stmt*
/// stmt       = word_stmt | empty_stmt
/// word_stmt  = Word opt_greedy(Semi)
/// empty_stmt = Semi
/// ```
///
/// The terminator is declared **greedy** ([`opt_greedy`]): the grammar states that a `;` right
/// after a word is its terminator, so the driver commits to it and drops the empty-statement
/// reading. With a plain `opt` the two readings fork and the losing one survives to EOF under the
/// byte lockstep, making `w;w;…w;` super-linear — see `tests/greedy_opt.rs`, which pins the greedy
/// winner and parses a large input.
fn greedy_opt() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn semi() -> Terminal {
			terminal("Semi", || named_token("Semi", ";"))
		}
		fn term() -> Rule {
			// Declared greedy: a `;` right after a word is its terminator, never a fresh empty
			// statement — the grammar states the preference the engine used to guess.
			rule("term", |_me| opt_greedy(&semi()))
		}
		fn word_stmt() -> Rule {
			rule("word_stmt", |_me| seq((&word(), &term())))
		}
		fn empty_stmt() -> Rule {
			rule("empty_stmt", |_me| seq((&semi(),)))
		}
		fn stmt() -> Rule {
			rule("stmt", |_me| alt((&word_stmt(), &empty_stmt())))
		}
		fn doc() -> Rule {
			rule("doc", |_me| repeat(&stmt()))
		}
		language
			.name("greedy_opt")
			.root(doc())
			.trivia(vec![whitespace()])
	})
	.expect("the greedy-opt grammar is well-formed")
}

/// Greedy vs. lazy optional made *observable*: `doc = opt(W) W` over a repeatable word `W`, so on
/// a single `W` the optional's token is also what follows it — the `[[W],[]]` shape again, but here
/// the two policies produce **different** parses, not just different performance.
///
/// - **Lazy** (`opt`): forks. The empty reading (skip the optional, let the lone `W` satisfy the
///   trailing `W`) succeeds, so a single `w` parses with no error.
/// - **Greedy** (`opt_greedy`): commits the optional to the present `W`, leaving the trailing `W`
///   unsatisfied — there is no ε fallback, so a single `w` is a parse error. Two words (`w w`)
///   parse cleanly under both.
///
/// This pins the declared-greedy semantics: the author owns the commitment, and a committed body
/// has no fallback. See `tests/opt_commit.rs`.
fn commit(greedy: bool) -> Language {
	Grammar::build((), move |language| {
		fn wordy() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		let optional = if greedy {
			opt_greedy(&wordy())
		} else {
			opt(&wordy())
		};
		let doc = rule("doc", move |_me| seq((optional.clone(), &wordy())));
		language.name("commit").root(doc).trivia(vec![whitespace()])
	})
	.expect("the commit grammar is well-formed")
}

/// A pratt `cast` led (`lhs as <type_ref>`), whose tail is a whole *rule* with a nullable
/// suffix — the `LedForm::Tail` shape the FOLLOW-seeding at `compile.rs` (A7) special-cases.
///
/// ```text
/// expr      = pratt(word, [ infix(+, binary, 5, 6), cast(as, type_ref, cast, 3) ])
/// type_ref  = Word (< Word >)?
/// ```
///
/// After `x as T`, the trailing `(< Word >)?` must *reduce* on a following operator so the
/// climb can continue — `x as T + y`. That needs `+` in FOLLOW(type_ref), which the loop never
/// reaches through normal productions (a Pratt led is not a production); the Tail-led seeding is
/// the only thing that puts it there. So this grammar fails to parse `x as T + y` if that
/// seeding regresses — the first coverage of that path. (Mode 0 only; the mode-crossing leak the
/// seeding actually hardcodes needs a mode-pinned tail — the next step.)
fn cast_follow() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn as_kw() -> Terminal {
			terminal("As", || named_token("As", "as"))
		}
		fn plus() -> Terminal {
			terminal("Plus", || named_token("Plus", "+"))
		}
		fn lt() -> Terminal {
			terminal("Lt", || named_token("Lt", "<"))
		}
		fn gt() -> Terminal {
			terminal("Gt", || named_token("Gt", ">"))
		}
		fn binary() -> Rule {
			node("binary")
		}
		fn cast_node() -> Rule {
			node("cast")
		}
		fn type_args() -> Rule {
			rule("type_args", |_me| seq((&lt(), &word(), &gt())))
		}
		fn maybe_args() -> Rule {
			rule("maybe_args", |_me| opt(&type_args()))
		}
		fn type_ref() -> Rule {
			rule("type_ref", |_me| seq((&word(), &maybe_args())))
		}
		fn expr() -> Rule {
			rule("expr", |_me| {
				pratt(
					&word(),
					[
						infix(&plus(), &binary(), 5, 6),
						cast(&as_kw(), &type_ref(), &cast_node(), 3),
					],
				)
			})
		}
		language
			.name("cast_follow")
			.root(expr())
			.trivia(vec![whitespace()])
	})
	.expect("the cast-follow grammar is well-formed")
}

/// As [`cast_follow`], but the whole pratt is pinned to a non-default lexer mode `"type"`, and
/// every token lives only in that mode. The cast tail (`type_ref`) therefore reduces by lexing
/// its lookahead in `"type"`, not mode 0 — so the FOLLOW-seeding's hardcoded `m.contains(&0)`
/// gate (A7) asks the wrong mode. It drops `+` (which is in `"type"`, not mode 0), so the tail
/// cannot reduce before it: `x as t + y` should fail under the mode-0 gate and parse once the
/// gate derives the tail's actual mode. `tests/cast_mode.rs` measures which.
fn cast_mode() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+").in_modes(["type"]))
		}
		fn as_kw() -> Terminal {
			terminal("As", || named_token("As", "as").in_modes(["type"]))
		}
		fn plus() -> Terminal {
			terminal("Plus", || named_token("Plus", "+").in_modes(["type"]))
		}
		fn lt() -> Terminal {
			terminal("Lt", || named_token("Lt", "<").in_modes(["type"]))
		}
		fn gt() -> Terminal {
			terminal("Gt", || named_token("Gt", ">").in_modes(["type"]))
		}
		fn binary() -> Rule {
			node("binary")
		}
		fn cast_node() -> Rule {
			node("cast")
		}
		fn type_args() -> Rule {
			rule("type_args", |_me| seq((&lt(), &word(), &gt())))
		}
		fn maybe_args() -> Rule {
			rule("maybe_args", |_me| opt(&type_args()))
		}
		fn type_ref() -> Rule {
			rule("type_ref", |_me| seq((&word(), &maybe_args())))
		}
		fn expr() -> Rule {
			let r = rule("expr", |_me| {
				pratt(
					&word(),
					[
						infix(&plus(), &binary(), 5, 6),
						cast(&as_kw(), &type_ref(), &cast_node(), 3),
					],
				)
			});
			r.in_mode("type");
			r
		}
		language
			.name("cast_mode")
			.root(expr())
			.trivia(vec![terminal("Ws", || {
				trivia_regex("Ws", r"[ \t]+").in_modes(["type"])
			})])
	})
	.expect("the cast-mode grammar is well-formed")
}

/// A **name slot at a non-led position** — `obj . name_slot(ident)` as a plain production, not
/// the Pratt member led. The reserved word `Kw` (marked `name_fallback(ident)`) is accepted as
/// the name only when the position is a `name_slot`, showing the fallback is no longer confined
/// to the member led (A8). The `use_slot`/plain pair attributes the acceptance to the slot.
///
/// ```text
/// root = obj Dot (name_slot(Ident) | Ident)
/// obj  = Ident | Kw
/// ```
fn name_slot_pos(use_slot: bool) -> Language {
	Grammar::build((), |language| {
		fn ident() -> Terminal {
			terminal("Ident", || named_regex("Ident", "[a-z]+"))
		}
		fn kw() -> Terminal {
			terminal("Kw", || named_token("Kw", "kw").name_fallback(&ident()))
		}
		fn dot() -> Terminal {
			terminal("Dot", || named_token("Dot", "."))
		}
		fn obj() -> Rule {
			rule("obj", |_me| alt((&ident(), &kw())))
		}
		let slot = if use_slot {
			rule("slot", move |_me| name_slot(&ident()))
		} else {
			rule("slot", move |_me| seq((&ident(),)))
		};
		let root = rule("root", move |_me| seq((&obj(), &dot(), &slot)));
		language
			.name("name_slot")
			.root(root)
			.trivia(vec![whitespace()])
	})
	.expect("the name-slot grammar is well-formed")
}

/// A pratt operator whose symbol is an arbitrary *token sequence* rebuilt from single tokens
/// (A9): `expr = pratt(word, [ infix_seq(At, [Hash, Bang], binary, 5, 6) ])`, so the operator
/// is `@` followed by `#` `!` — three *different* tokens. The old `infix_rep` could only repeat
/// one token plus a trailing; a mixed sequence like this was inexpressible. Keeping each piece
/// its own token is what lets overlapping runs split (the `>>` / `>>=` motivation), now general.
fn op_seq() -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn at() -> Terminal {
			terminal("At", || named_token("At", "@"))
		}
		fn hash() -> Terminal {
			terminal("Hash", || named_token("Hash", "#"))
		}
		fn bang() -> Terminal {
			terminal("Bang", || named_token("Bang", "!"))
		}
		fn binary() -> Rule {
			node("binary")
		}
		fn expr() -> Rule {
			rule("expr", |_me| {
				pratt(
					&word(),
					[infix_seq(&at(), &[&hash(), &bang()], &binary(), 5, 6)],
				)
			})
		}
		language
			.name("op_seq")
			.root(expr())
			.trivia(vec![whitespace()])
	})
	.expect("the op-seq grammar is well-formed")
}

/// A pratt `optional_index` led (`T[]` vs `T[K]`): the atom is a type name, the led is
/// `[ expr? ]` producing an `index` node. The `OptionalIndexTail` peek — whether an inner
/// expression follows the `[` or the `]` closes immediately — is the only fully-unexercised
/// runtime arm without this grammar. See `tests/optional_index.rs`.
fn optional_index_lang() -> Language {
	Grammar::build((), |language| {
		fn name() -> Terminal {
			terminal("Name", || named_regex("Name", "[A-Za-z_][A-Za-z0-9_]*"))
		}
		fn lbracket() -> Terminal {
			terminal("LBracket", || named_token("LBracket", "["))
		}
		fn rbracket() -> Terminal {
			terminal("RBracket", || named_token("RBracket", "]"))
		}
		fn index() -> Rule {
			node("index")
		}
		fn expr() -> Rule {
			rule("expr", |_me| {
				pratt(
					&name(),
					[optional_index(&lbracket(), &rbracket(), &index(), 13)],
				)
			})
		}
		language
			.name("optional_index")
			.root(expr())
			.trivia(vec![whitespace()])
	})
	.expect("the optional-index grammar is well-formed")
}

/// A minimal `item*` grammar, generated per direction and per whether line breaks are a
/// breaking trivia kind, so the four combinations can be compared on identical input. A
/// non-breaking variant lumps breaks into one whitespace kind; a breaking variant splits them
/// out so a break divides the run.
fn items(policy: TriviaPolicy, breaking: bool) -> Language {
	Grammar::build((), |language| {
		fn item() -> Rule {
			rule("item", |_me| {
				seq((&terminal("Ident", || named_regex("Ident", "[a-z]+")),))
			})
		}
		fn doc() -> Rule {
			rule("doc", |_me| repeat(&item()))
		}
		let trivia = if breaking {
			vec![spaces(), line_break()]
		} else {
			vec![whitespace()]
		};
		language
			.name("items")
			.root(doc())
			.trivia_policy(policy)
			.trivia(trivia)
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
fn mode_switch(policy: TriviaPolicy, breaking: bool) -> Language {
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
		// Trivia lives in both modes, so the run at the mode-change boundary lexes either way.
		// The breaking variant splits the line break into its own kind, in both modes.
		let trivia = if breaking {
			vec![
				terminal("Ws", || {
					trivia_regex("Ws", r"[ \t]+").in_modes(["default", "inner"])
				}),
				terminal("Newline", || {
					trivia_regex("Newline", r"[\r\n]+")
						.breaking()
						.in_modes(["default", "inner"])
				}),
			]
		} else {
			vec![terminal("Ws", || {
				trivia_regex("Ws", r"[ \t\r\n]+").in_modes(["default", "inner"])
			})]
		};
		language
			.name("modeswitch")
			.root(doc())
			.trivia_policy(policy)
			.trivia(trivia)
	})
	.expect("the mode-switch grammar is well-formed")
}

/// `doc = outer item*`, `outer = inner`, `inner = Word` — two nested closes at the same
/// point, so a run divided by the innermost close is seen again by its ancestors.
fn nested() -> Language {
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
			.trivia_policy(TriviaPolicy::Trailing)
			.trivia(vec![spaces(), line_break()])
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
			.trivia_policy(TriviaPolicy::Trailing)
			.trivia(vec![spaces(), line_break(), comment()])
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
			.trivia_policy(TriviaPolicy::Trailing)
			.trivia(vec![
				terminal("Ws", || trivia_regex("Ws", r"[ \t]+")),
				terminal("Newline", || {
					trivia_regex("Newline", "[\\r\\n\u{2028}\u{2029}]+").breaking()
				}),
			])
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
			.trivia_policy(TriviaPolicy::Trailing)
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
			.trivia_policy(TriviaPolicy::Trailing)
			.trivia(vec![whitespace()])
	})
	.expect("the pratt-trailing grammar is well-formed")
}

/// Trivia for the break-sensitive grammars: spaces and tabs as a non-breaking kind, and the
/// ASCII plus Unicode LINE (U+2028) / PARAGRAPH (U+2029) breaks as a **breaking** kind. The
/// grammar decides that alphabet — the engine has no notion of a break of its own — so a
/// zero-width guard fires on any of these and a test can probe which characters count.
fn break_trivia() -> Vec<Terminal> {
	vec![
		terminal("Ws", || trivia_regex("Ws", r"[ \t]+")),
		terminal("Newline", || {
			trivia_regex("Newline", "[\\r\\n\u{2028}\u{2029}]+").breaking()
		}),
	]
}

/// `root = word (no_break_before())? word` — the plain zero-width break guard, with and
/// without it. With the guard, a break in the gap kills the reading and the parse fails;
/// without it the identical input parses, so a test can attribute the failure to the guard
/// rather than to the token stream. The breaking kind carries the Unicode separators, so a
/// test can also pin what counts as a break.
fn break_guard(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		let root = rule("root", move |_me| {
			if guarded {
				seq((&word(), &no_break_before(), &word()))
			} else {
				seq((&word(), &word()))
			}
		});
		language
			.name("break_guard")
			.root(root)
			.trivia(break_trivia())
	})
	.expect("the break-guard grammar is well-formed")
}

/// Which guard the follow-gated grammar places before its tail.
#[derive(Clone, Copy)]
enum Follow {
	/// No guard — the baseline.
	Plain,
	/// `not_followed_by_one_of([Bang])`: the *pure* negative lookahead. A break does not save it.
	Pure,
	/// `any([not(token_in(0, [Bang])), break_before()])`: the negative lookahead *composed* with
	/// a break escape — the behaviour A1 used to fuse in, now opt-in.
	Escaped,
}

/// `root = word guard? tail`, `tail = Bang word | word`. The guard kills the reading when the
/// next token is `Bang`. The pure form dies even across a break; the escaped form composes a
/// break escape so a break before `Bang` lets the reading survive — the A1 decoupling.
fn follow_gated(follow: Follow) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn bang() -> Terminal {
			terminal("Bang", || named_token("Bang", "!"))
		}
		fn bang_word() -> Rule {
			rule("bang_word", |_me| seq((&bang(), &word())))
		}
		fn tail() -> Rule {
			rule("tail", |_me| alt((&bang_word(), &word())))
		}
		let root = rule("root", move |_me| match follow {
			Follow::Plain => seq((&word(), &tail())),
			Follow::Pure => seq((&word(), &not_followed_by_one_of(&[&bang()]), &tail())),
			Follow::Escaped => {
				let guard = assert(any(vec![not(token_in(0, &[&bang()])), break_before()]));
				seq((&word(), &guard, &tail()))
			}
		});
		language
			.name("follow_gated")
			.root(root)
			.trivia(break_trivia())
	})
	.expect("the follow-gated grammar is well-formed")
}

/// `root = (not_when_followed_by(Kw, [LParen]))? body`, `body = Kw rest | word`,
/// `rest = LParen RParen | word`. The two-token assertion kills only the `Kw (` reading —
/// when the current token is `Kw` *and* the one after is `(`. With and without the guard.
fn two_token(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn kw() -> Terminal {
			terminal("Kw", || named_token("Kw", "kw"))
		}
		fn lparen() -> Terminal {
			terminal("LParen", || named_token("LParen", "("))
		}
		fn rparen() -> Terminal {
			terminal("RParen", || named_token("RParen", ")"))
		}
		fn paren_pair() -> Rule {
			rule("paren_pair", |_me| seq((&lparen(), &rparen())))
		}
		fn rest() -> Rule {
			rule("rest", |_me| alt((&paren_pair(), &word())))
		}
		fn kw_rest() -> Rule {
			rule("kw_rest", |_me| seq((&kw(), &rest())))
		}
		fn body() -> Rule {
			rule("body", |_me| alt((&kw_rest(), &word())))
		}
		let root = rule("root", move |_me| {
			if guarded {
				seq((&not_when_followed_by(&kw(), &[&lparen()]), &body()))
			} else {
				seq((&body(),))
			}
		});
		language.name("two_token").root(root).trivia(break_trivia())
	})
	.expect("the two-token grammar is well-formed")
}

/// `expr = pratt(word, [postfix|postfix_no_break(Bang, unary, 5)])`, `root = expr`. The
/// restricted led is dropped when a break precedes the operator, leaving the operator token
/// unconsumed (a diagnostic); the plain led is not. Same Unicode-break trivia as the guard,
/// so a test can pin the break gap the led scans (the second site of A3).
fn restricted_led(restricted: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn bang() -> Terminal {
			terminal("Bang", || named_token("Bang", "!"))
		}
		fn unary() -> Rule {
			node("unary")
		}
		let expr = rule("expr", move |_me| {
			let led = if restricted {
				postfix_no_break(&bang(), &unary(), 5)
			} else {
				postfix(&bang(), &unary(), 5)
			};
			pratt(&word(), [led])
		});
		let root = rule("root", move |_me| seq((&expr,)));
		language
			.name("restricted_led")
			.root(root)
			.trivia(break_trivia())
	})
	.expect("the restricted-led grammar is well-formed")
}

/// `expr = pratt(word, [postfix|postfix_guarded(Bang, unary, 5, adjacent_gap())])`. The guarded
/// led applies only when the operator *touches* its operand — `a!` binds, `a !` does not —
/// showing a led can now carry an arbitrary predicate, not just the break restriction.
fn adjacent_led(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn bang() -> Terminal {
			terminal("Bang", || named_token("Bang", "!"))
		}
		fn unary() -> Rule {
			node("unary")
		}
		let expr = rule("expr", move |_me| {
			let led = if guarded {
				postfix_guarded(&bang(), &unary(), 5, adjacent_gap())
			} else {
				postfix(&bang(), &unary(), 5)
			};
			pratt(&word(), [led])
		});
		let root = rule("root", move |_me| seq((&expr,)));
		language
			.name("adjacent_led")
			.root(root)
			.trivia(vec![whitespace()])
	})
	.expect("the adjacent-led grammar is well-formed")
}

/// `expr = pratt(atom, [member(Dot, Ident, member, 5)])`, `atom = Ident | Kw`. The reserved
/// word `Kw` is accepted as a member name (re-kinded to `Ident`) only when marked with
/// `name_fallback` — and, unlike a contextual keyword, only in member position. With and
/// without the marking, so a test can attribute the acceptance to it.
fn member_fallback(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn ident() -> Terminal {
			terminal("Ident", || named_regex("Ident", "[a-z]+"))
		}
		// Memoized by name, so the atom and the fallback marking share one terminal.
		let kw = move || {
			terminal("Kw", move || {
				let base = named_token("Kw", "kw");
				if guarded {
					base.name_fallback(&ident())
				} else {
					base
				}
			})
		};
		fn dot() -> Terminal {
			terminal("Dot", || named_token("Dot", "."))
		}
		fn member_node() -> Rule {
			node("member")
		}
		let atom = rule("atom", move |_me| alt((&ident(), &kw())));
		let expr = rule("expr", move |_me| {
			pratt(&atom, [member(&dot(), &ident(), &member_node(), 5)])
		});
		let root = rule("root", move |_me| seq((&expr,)));
		language
			.name("member_fallback")
			.root(root)
			.trivia(vec![whitespace()])
	})
	.expect("the member-fallback grammar is well-formed")
}

/// `root = Hash? word`, `Hash` marked `anchored_start` (or not). The anchored token matches
/// only at byte offset 0, so leading trivia vetoes it; the plain token matches anywhere.
fn start_anchor(anchored: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		let hash = move || {
			terminal("Hash", move || {
				let base = named_token("Hash", "#");
				if anchored {
					base.anchored_start()
				} else {
					base
				}
			})
		};
		let maybe_hash = rule("maybe_hash", move |_me| opt(&hash()));
		let root = rule("root", move |_me| seq((&maybe_hash, &word())));
		language
			.name("start_anchor")
			.root(root)
			.trivia(vec![whitespace()])
	})
	.expect("the start-anchor grammar is well-formed")
}

/// `root = QDot word | Q dotnum`, where `QDot` (`?.`) is optionally marked to not match when
/// the next byte is a digit. So `?.5` lexes `?` then `.5` under the guard, but `?.` then a
/// stray `5` without it. `dotnum` is `.<digits>`.
fn byte_ahead(guarded: bool) -> Language {
	Grammar::build((), |language| {
		fn word() -> Terminal {
			terminal("Word", || named_regex("Word", "[a-z]+"))
		}
		fn q() -> Terminal {
			terminal("Q", || named_token("Q", "?"))
		}
		fn dotnum() -> Terminal {
			terminal("DotNum", || named_regex("DotNum", "\\.[0-9]+"))
		}
		let qdot = move || {
			terminal("QDot", move || {
				let base = named_token("QDot", "?.");
				if guarded {
					base.not_followed_by(&[('0', '9')])
				} else {
					base
				}
			})
		};
		let qdot_word = rule("qdot_word", move |_me| seq((&qdot(), &word())));
		let q_dotnum = rule("q_dotnum", |_me| seq((&q(), &dotnum())));
		let root = rule("root", move |_me| alt((&qdot_word, &q_dotnum)));
		language
			.name("byte_ahead")
			.root(root)
			.trivia(vec![whitespace()])
	})
	.expect("the byte-ahead grammar is well-formed")
}

/// Ordinary roles nested under alternate, optional, and repeated regions with
/// leading tokens. The generated AST fixture pins capture-relative insertion
/// points while still requiring one fallback boundary on absent paths.
fn role_regions() -> Language {
	Grammar::build((), |language| {
		fn a() -> Terminal {
			terminal("A", || named_token("A", "a"))
		}
		fn b() -> Terminal {
			terminal("B", || named_token("B", "b"))
		}
		fn c() -> Terminal {
			terminal("C", || named_token("C", "c"))
		}
		fn q() -> Terminal {
			terminal("Q", || named_token("Q", "q"))
		}
		fn o() -> Terminal {
			terminal("O", || named_token("O", "o"))
		}
		fn s() -> Terminal {
			terminal("S", || named_token("S", "s"))
		}
		fn r() -> Terminal {
			terminal("R", || named_token("R", "r"))
		}
		fn n() -> Terminal {
			terminal("N", || named_token("N", "n"))
		}
		fn x() -> Terminal {
			terminal("X", || named_token("X", "x"))
		}
		fn t() -> Terminal {
			terminal("T", || named_token("T", "t"))
		}
		fn u() -> Terminal {
			terminal("U", || named_token("U", "u"))
		}
		fn alternate_case() -> Rule {
			rule("alternate-case", |_me| {
				alt((seq((&a(), named("value", &b()))), seq((&c(),))))
			})
		}
		fn optional_case() -> Rule {
			rule("optional-case", |_me| {
				seq((&q(), opt(seq((&o(), named("value", &b()))))))
			})
		}
		fn repeated_case() -> Rule {
			rule("repeated-case", |_me| {
				seq((&s(), repeat(seq((&r(), named("values", &b()))))))
			})
		}
		fn bounded_repeat_case() -> Rule {
			rule("bounded-repeat-case", |_me| {
				seq((
					&o(),
					named("values", &b()),
					repeat(seq((&r(), named("values", &b())))),
					&q(),
				))
			})
		}
		fn nested_nullable_case() -> Rule {
			rule("nested-nullable-case", |_me| {
				alt((seq((&n(), opt(named("value", &b())))), seq((&x(),))))
			})
		}
		fn nested_repeat_case() -> Rule {
			rule("nested-repeat-case", |_me| {
				seq((&t(), repeat(alt((named("values", &a()), seq((&x(),)))))))
			})
		}
		fn terminal_offsets_case() -> Rule {
			rule("terminal-offsets-case", |_me| {
				seq((&u(), named("head", &a()), repeat(named("tails", &a()))))
			})
		}
		fn document() -> Rule {
			rule("document", |_me| {
				alt((
					named("alternate", &alternate_case()),
					named("bounded-repeat", &bounded_repeat_case()),
					named("nested-nullable", &nested_nullable_case()),
					named("nested-repeat", &nested_repeat_case()),
					named("optional", &optional_case()),
					named("repeated", &repeated_case()),
					named("terminal-offsets", &terminal_offsets_case()),
				))
			})
		}

		language
			.name("role_regions")
			.root(document())
			.trivia(vec![whitespace()])
	})
	.expect("the role-region grammar is well-formed")
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	// One language per (direction, breaking) — the tests compare where a line break lands. A
	// non-breaking variant treats a newline like any other whitespace; a breaking one splits it
	// out as its own kind so it divides the run (the old `split_at_newline: true`).
	for (policy, breaking, stem) in [
		(TriviaPolicy::Leading, false, "items_leading"),
		(TriviaPolicy::Trailing, false, "items_trailing"),
		(TriviaPolicy::Leading, true, "items_leading_split"),
		(TriviaPolicy::Trailing, true, "items_trailing_split"),
	] {
		// Each is `include!`d into its own module, so identical type names do not collide.
		let source = items(policy, breaking).generate().expect("LL(1)");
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

	let role_regions = role_regions();
	fs::write(
		out.join("role_regions.rs"),
		role_regions
			.generate()
			.expect("the role-region grammar is LL(1)"),
	)
	.expect("write generated role-region language");
	fs::write(out.join("role_regions_ast.rs"), role_regions.generate_ast())
		.expect("write generated role-region AST");

	for (language, stem) in [
		(adjacency(true), "adjacency_guarded"),
		(adjacency(false), "adjacency_plain"),
		(contextual_keyword(), "contextual"),
		(mini_sequence(), "mini_seq"),
		(
			mode_switch(TriviaPolicy::Trailing, false),
			"mode_switch_trailing",
		),
		(
			mode_switch(TriviaPolicy::Trailing, true),
			"mode_switch_split",
		),
		(nested(), "nested_split"),
		(crlf(), "crlf"),
		(unicode_breaks(), "unicode_breaks"),
		(nullable(), "nullable"),
		(pratt_trailing(), "pratt_trailing"),
		(greedy_opt(), "greedy_opt"),
		(commit(true), "commit_greedy"),
		(commit(false), "commit_lazy"),
		(cast_follow(), "cast_follow"),
		(cast_mode(), "cast_mode"),
		(name_slot_pos(true), "name_slot_slot"),
		(name_slot_pos(false), "name_slot_plain"),
		(op_seq(), "op_seq"),
		(optional_index_lang(), "optional_index"),
		// Slice 1 — the previously untested engine machinery, each as a guarded/plain pair.
		(break_guard(true), "break_guard_guarded"),
		(break_guard(false), "break_guard_plain"),
		(follow_gated(Follow::Plain), "follow_gated_plain"),
		(follow_gated(Follow::Pure), "follow_gated_pure"),
		(follow_gated(Follow::Escaped), "follow_gated_escaped"),
		(two_token(true), "two_token_guarded"),
		(two_token(false), "two_token_plain"),
		(restricted_led(true), "restricted_led_restricted"),
		(restricted_led(false), "restricted_led_plain"),
		(adjacent_led(true), "adjacent_led_guarded"),
		(adjacent_led(false), "adjacent_led_plain"),
		(member_fallback(true), "member_fallback_marked"),
		(member_fallback(false), "member_fallback_plain"),
		(start_anchor(true), "start_anchor_anchored"),
		(start_anchor(false), "start_anchor_plain"),
		(byte_ahead(true), "byte_ahead_guarded"),
		(byte_ahead(false), "byte_ahead_plain"),
	] {
		let source = language.generate().expect("LL(1)");
		fs::write(out.join(format!("{stem}.rs")), source).expect("write generated language");
	}

	println!("cargo::rerun-if-changed=build.rs");
}
