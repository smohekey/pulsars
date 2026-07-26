//! Build script: define JSON as a grammar, then have the builder generate the whole
//! front-end — lexer DFA, parse table, kind enums, and the typed AST layer — into
//! `OUT_DIR`. The crate `include!`s the result, so this grammar is the single source
//! of truth for the language.
//!
//! JSON is deliberately the *small* example: it is LL(1), has no lexer modes and no
//! contextual keywords, and every construct here is one a reader meets in their first
//! grammar. See `examples/pulsars-arithmetic` for the harder machinery.
//!
//! Written in the functional **rule-per-function** style: each terminal and rule is a
//! function, and `terminal`/`rule` memoize on the name against the ambient `Grammar`,
//! so calling `value()` from three places yields one rule, not three.

use std::{env, fs, path::Path};

use pulsars_syntax_builder::{
	alt, category, named, named_regex, named_token, opt, repeat, rule, seq, terminal, trivia_regex,
	Grammar, Language, Rule, Terminal,
};

// ── Terminals ────────────────────────────────────────────────────────────────

fn string() -> Terminal {
	// RFC 8259 §7 exactly: unescaped is any char except `"`, `\`, and the C0 controls
	// (so a literal newline inside a string is *not* a string), and the only escapes are
	// `"\/bfnrt` plus `\uXXXX`. `\\.` would have been shorter but accepts `\q`, which is
	// not JSON — an example that quietly parses non-JSON is worse than no example.
	terminal("String", || {
		named_regex(
			"String",
			r#""([^"\\\x00-\x1F]|\\(["\\/bfnrt]|u[0-9a-fA-F]{4}))*""#,
		)
	})
}
fn number() -> Terminal {
	terminal("Number", || {
		named_regex("Number", r"-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][-+]?[0-9]+)?")
	})
}
fn r#true() -> Terminal {
	terminal("True", || named_token("True", "true"))
}
fn r#false() -> Terminal {
	terminal("False", || named_token("False", "false"))
}
fn null() -> Terminal {
	terminal("Null", || named_token("Null", "null"))
}
fn lbrace() -> Terminal {
	terminal("LBrace", || named_token("LBrace", "{"))
}
fn rbrace() -> Terminal {
	terminal("RBrace", || named_token("RBrace", "}"))
}
fn lbracket() -> Terminal {
	terminal("LBracket", || named_token("LBracket", "["))
}
fn rbracket() -> Terminal {
	terminal("RBracket", || named_token("RBracket", "]"))
}
fn comma() -> Terminal {
	terminal("Comma", || named_token("Comma", ","))
}
fn colon() -> Terminal {
	terminal("Colon", || named_token("Colon", ":"))
}

/// Whitespace is **trivia**: lexed and kept in the tree (so the source round-trips
/// byte for byte) but never fed to the parser, and skipped by the typed accessors.
fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t\r\n]+"))
}

// ── Rules ────────────────────────────────────────────────────────────────────

/// `value` is a **category**: a transparent alternation. It emits no wrapper node, so
/// a value in the tree *is* the concrete `object`/`array`/`literal`, and the typed AST
/// layer turns it into a genuine `enum Value { Object(..), Array(..), Literal(..) }`.
fn value() -> Rule {
	rule("value", |_me| category((&object(), &array(), &literal())))
}

/// The scalar leaves, gathered into one rule so `value`'s category has a single arm
/// for them. `cast`-free: each alternative is a bare terminal.
fn literal() -> Rule {
	rule("literal", |_me| {
		alt((&string(), &number(), &r#true(), &r#false(), &null()))
	})
}

/// A member key is a syntax node rather than an interpreted string value.
///
/// This lets later language layers retain the complete typed source subtree
/// without assigning JSON string semantics in the generic HIR framework.
fn key() -> Rule {
	rule("key", |_me| seq((named("value", &string()),)))
}

/// `{ }` or `{ member (, member)* }`. The `members` role is `Many`, so the generated
/// AST gets `members()` to read and `push_member`/`insert_member`/`remove_member` to
/// edit — the mutators named from the role's *singular*.
fn object() -> Rule {
	rule("object", |_me| {
		seq((
			&lbrace(),
			opt(seq((
				named("members", &member()),
				repeat(seq((&comma(), named("members", &member())))),
			))),
			&rbrace(),
		))
	})
}

/// `"key": value` — one typed syntax role per side.
fn member() -> Rule {
	rule("member", |_me| {
		seq((named("key", &key()), &colon(), named("value", &value())))
	})
}

/// `[ ]` or `[ value (, value)* ]`. `elements` is `Many`, giving `push_element` etc.
fn array() -> Rule {
	rule("array", |_me| {
		seq((
			&lbracket(),
			opt(seq((
				named("elements", &value()),
				repeat(seq((&comma(), named("elements", &value())))),
			))),
			&rbracket(),
		))
	})
}

fn json() -> Language {
	Grammar::build((), |language| {
		language
			.name("json")
			.root(value())
			.trivia(vec![whitespace()])
	})
	.expect("the JSON grammar is well-formed")
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	// The language itself: kind enums, lexer DFA, parse table, `token_id`/`rule_kind`.
	let source = json().generate().expect("the JSON grammar is LL(1)");
	fs::write(out.join("json.rs"), source).expect("write generated language");

	// The typed AST layer over it.
	let ast = json().generate_ast();
	fs::write(out.join("json_ast.rs"), ast).expect("write generated AST");

	println!("cargo::rerun-if-changed=build.rs");
}
