//! Build script: an arithmetic-expression language whose expression rule is a
//! **Pratt** (precedence-climbing) rule, generated in full into `OUT_DIR`.
//!
//! This is the *harder* example. Where `examples/pulsars-json` shows the constructs a
//! first grammar needs, this one exercises the machinery that makes expression
//! languages tractable:
//!
//!   - every operator form — prefix, postfix, infix, ternary, call, index, member —
//!     declared as a binding power rather than a precedence-tier rule
//!   - a **flat** tree: `1 + 2 * 3` is `binary(binary)`, not a stack of tier wrappers,
//!     because precedence falls out of the binding powers instead of the grammar shape
//!   - a `category` over the transparent Pratt rule, so operand roles resolve to an
//!     `Expr` enum covering every operator node
//!
//! Written in the functional **rule-per-function** style over the ambient `Grammar`.

use std::{env, fs, path::Path};

use pulsars_syntax_builder::{
	alt, call, index, infix, member, named_regex, named_token, node, postfix, pratt, prefix, rule,
	seq, terminal, ternary, trivia_regex, Grammar, Language, Rule, Terminal,
};

// ── Terminals ────────────────────────────────────────────────────────────────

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
fn minus() -> Terminal {
	terminal("Minus", || named_token("Minus", "-"))
}
fn star() -> Terminal {
	terminal("Star", || named_token("Star", "*"))
}
fn slash() -> Terminal {
	terminal("Slash", || named_token("Slash", "/"))
}
/// Postfix factorial — `5!`.
fn bang() -> Terminal {
	terminal("Bang", || named_token("Bang", "!"))
}
/// Prefix negation — `~a`.
fn tilde() -> Terminal {
	terminal("Tilde", || named_token("Tilde", "~"))
}
fn question() -> Terminal {
	terminal("Question", || named_token("Question", "?"))
}
fn colon() -> Terminal {
	terminal("Colon", || named_token("Colon", ":"))
}
fn comma() -> Terminal {
	terminal("Comma", || named_token("Comma", ","))
}
fn dot() -> Terminal {
	terminal("Dot", || named_token("Dot", "."))
}
fn lparen() -> Terminal {
	terminal("LParen", || named_token("LParen", "("))
}
fn rparen() -> Terminal {
	terminal("RParen", || named_token("RParen", ")"))
}
fn lbracket() -> Terminal {
	terminal("LBracket", || named_token("LBracket", "["))
}
fn rbracket() -> Terminal {
	terminal("RBracket", || named_token("RBracket", "]"))
}

// ── Rules ────────────────────────────────────────────────────────────────────

/// The Pratt rule's **atom**: what an operand bottoms out at.
fn primary() -> Rule {
	rule("primary", |_me| alt((&number(), &ident(), &paren())))
}

/// `( expr )` — grouping is an ordinary rule, not an operator. Parentheses override
/// precedence by nesting the Pratt rule, so nothing special is needed for them.
fn paren() -> Rule {
	rule("paren", |_me| seq((&lparen(), &expr(), &rparen())))
}

// The operator **product kinds**. Each is bodyless (`node`): the climbing loop
// builds them, so they have no production of their own. Several operators can share
// one — every infix here produces `binary`, kept apart by its operator token.
fn binary() -> Rule {
	node("binary")
}
fn unary() -> Rule {
	node("unary")
}
fn conditional() -> Rule {
	node("conditional")
}
fn call_node() -> Rule {
	node("call")
}
fn index_node() -> Rule {
	node("index")
}
fn member_node() -> Rule {
	node("member")
}

/// The expression rule. Binding powers, not nesting, encode precedence: a higher
/// number binds tighter, and an infix whose right power exceeds its left is
/// left-associative (so `10-2-3` groups as `(10-2)-3`).
fn expr() -> Rule {
	rule("expr", |_me| {
		pratt(
			&primary(),
			[
				// Unary, binding tighter than any infix.
				prefix(&tilde(), &unary(), 9),  // ~a
				postfix(&bang(), &unary(), 11), // a!
				// Additive, then multiplicative binding tighter. Both left-associative.
				infix(&plus(), &binary(), 5, 6),
				infix(&minus(), &binary(), 5, 6),
				infix(&star(), &binary(), 7, 8),
				infix(&slash(), &binary(), 7, 8),
				// `a ? b : c`, right-associative (right power below left). The middle is
				// driven by the whole `expr` rule, so it may be any expression.
				ternary(&question(), &colon(), &conditional(), &expr(), 4, 3),
				// Postfix-shaped operators that bind tightest, so `a.b(c)` groups left.
				call(&lparen(), &comma(), &rparen(), &call_node(), 13), // f(a, b)
				index(&lbracket(), &rbracket(), &index_node(), 13),     // a[b]
				member(&dot(), &ident(), &member_node(), 13),           // a.b
			],
		)
	})
}

fn arithmetic() -> Language {
	Grammar::build((), |language| {
		language
			.name("arithmetic")
			.root(expr())
			.trivia(vec![whitespace()])
	})
	.expect("the arithmetic grammar is well-formed")
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	let source = arithmetic()
		.generate()
		.expect("the arithmetic grammar is LL(1)");
	fs::write(out.join("arithmetic.rs"), source).expect("write generated language");

	let ast = arithmetic().generate_ast();
	fs::write(out.join("arithmetic_ast.rs"), ast).expect("write generated AST");

	println!("cargo::rerun-if-changed=build.rs");
}
