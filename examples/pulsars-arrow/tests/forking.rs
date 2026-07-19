//! The forking driver on a grammar that has no LL(1) table.
//!
//! `(a)` and `(a) => b` are identical until the `=>`, so a single token of lookahead at
//! `(` cannot decide between `arrow` and `paren`. This is the case the forking driver
//! exists for, and the one place in the workspace where it is demonstrably *more
//! general* than the deterministic PDA rather than merely different: the PDA cannot
//! parse this language at all, because no table can be built for it.

use pulsars_arrow::{rule_kind, table, token_id, Arrow, ArrowSyntax};
use pulsars_syntax::{Cursor, ParseTable};

fn parse(table: &ParseTable, source: &str) -> (String, usize, Cursor<Arrow>) {
	let (tree, diagnostics) =
		pulsars_syntax::parse::<Arrow, _, _>(table, source, token_id, rule_kind);
	(tree.text(), diagnostics.len(), tree.cursor())
}

/// The node-kind shape, tokens dropped.
fn shape(cursor: &Cursor<Arrow>) -> String {
	if cursor.is_token() {
		return String::new();
	}
	let kids: Vec<String> = cursor
		.children()
		.iter()
		.filter(|c| !c.is_token())
		.map(shape)
		.collect();
	if kids.is_empty() {
		cursor.kind().to_owned()
	} else {
		format!("{}({})", cursor.kind(), kids.join(","))
	}
}

fn shape_of(table: &ParseTable, source: &str) -> String {
	let (text, errors, cursor) = parse(table, source);
	assert_eq!(text, source, "round trip failed for {source:?}");
	assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	shape(&cursor)
}

#[test]
fn the_grammar_has_no_ll1_table() {
	// The premise of this example, asserted rather than asserted-in-prose. `build.rs`
	// calls `generate_forking`; plain `generate` would fail here, and if this grammar
	// ever became LL(1) the example would stop testing what it claims to.
	//
	// The grammar is rebuilt here rather than imported because a `Language` value lives
	// in the build script — the crate itself only sees generated code.
	use pulsars_syntax_builder::{
		alt, infix, named_regex, named_token, node, pratt, rule, seq, terminal, Grammar, Rule, Terminal,
	};

	fn ident() -> Terminal {
		terminal("Ident", || named_regex("Ident", "[A-Za-z_][A-Za-z0-9_]*"))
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
	fn plus() -> Terminal {
		terminal("Plus", || named_token("Plus", "+"))
	}
	fn expr() -> Rule {
		rule("expr", |_me| {
			pratt(&primary(), [infix(&plus(), &node("binary"), 5, 6)])
		})
	}
	fn primary() -> Rule {
		rule("primary", |_me| alt((&ident(), &group())))
	}
	fn group() -> Rule {
		rule("group", |_me| alt((&arrow(), &paren())))
	}
	fn arrow() -> Rule {
		rule("arrow", |_me| {
			seq((&lparen(), &ident(), &rparen(), &fat(), &expr()))
		})
	}
	fn paren() -> Rule {
		rule("paren", |_me| seq((&lparen(), &expr(), &rparen())))
	}

	let grammar = Grammar::build((), |language| language.name("conflict").root(expr()))
		.expect("the grammar is well-formed");

	assert!(
		grammar.compile().is_err(),
		"expected an LL(1) conflict on `(` — this example is pointless without one"
	);
	assert!(
		grammar.compile_forking().is_ok(),
		"the forking compiler must accept what the LL(1) one rejects"
	);
}

#[test]
fn the_conflict_resolves_on_the_token_that_disambiguates() {
	let table = table();

	// Identical prefixes, decided only by what follows the `)`.
	assert_eq!(shape_of(&table, "(a)"), "primary(group(paren(primary)))");
	assert_eq!(
		shape_of(&table, "(a) => b"),
		"primary(group(arrow(primary)))"
	);
}

#[test]
fn the_fork_happens_inside_a_pratt_atom() {
	let table = table();

	// The conflicting group is the Pratt rule's *operand*, so the fork is taken mid-climb
	// and has to survive being wrapped by the operator that follows it.
	assert_eq!(
		shape_of(&table, "(a) + 1"),
		"binary(primary(group(paren(primary))),primary)"
	);
	assert_eq!(
		shape_of(&table, "(a) => b + 1"),
		"primary(group(arrow(binary(primary,primary))))"
	);
}

#[test]
fn nested_and_chained_arrows_resolve() {
	let table = table();

	for source in [
		"(a) => (b) => c",
		"((a))",
		"((a) => b)",
		"(a) => (b)",
		"1 + (a) => b",
		"(a) => b + (c) => d",
	] {
		let (text, errors, _) = parse(&table, source);
		assert_eq!(text, source, "round trip failed for {source:?}");
		assert_eq!(errors, 0, "unexpected diagnostics for {source:?}");
	}
}

#[test]
fn ambiguous_prefixes_still_round_trip_when_truncated() {
	let table = table();

	// Truncated at or before the disambiguating token, so no reading completes. The
	// parser must still return every byte.
	for source in ["(", "(a", "(a)", "(a) ", "(a) =>", "(a) => ", "((a"] {
		let (text, _, _) = parse(&table, source);
		assert_eq!(text, source, "lossless recovery failed for {source:?}");
	}
}

#[test]
fn the_typed_ast_reads_a_forked_parse() {
	use pulsars_arrow::ast::{self, AstNode};

	// The forking front-end changes how the tree is found, not what it looks like: the
	// generated AST is the same shape it would be for an LL(1) language.
	let arrow = ast::Arrow::parse("(x) => y").expect("an arrow parses standalone");
	assert_eq!(arrow.parameter().as_deref(), Some("x"));
	assert!(arrow.body().is_some());
	assert_eq!(arrow.editor().borrow().text(), "(x) => y");
}

#[test]
fn a_paren_is_not_mistaken_for_an_arrow() {
	let table = table();
	let (_, _, cursor) = parse(&table, "(a)");

	// Guard against the fork resolving the wrong way and still round-tripping: the tree
	// must contain no `arrow` node at all.
	fn contains(cursor: &Cursor<Arrow>, kind: ArrowSyntax) -> bool {
		if cursor.syntax_kind() == Some(kind) {
			return true;
		}
		cursor.children().iter().any(|c| contains(c, kind))
	}

	assert!(!contains(&cursor, ArrowSyntax::Arrow));
	assert!(contains(&cursor, ArrowSyntax::Paren));
}
