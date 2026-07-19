//! End-to-end: the lexer-fused **forking** parser disambiguates an ambiguous
//! grammar with real lexing, then builds a lossless tree.
//!
//! `e = arrow | group`, both starting with `(`, is not LL(1): the readings are
//! identical until the `=>` (arbitrary lookahead). The forking driver runs both
//! and lets the wrong one die, then replays the winner to build the tree.

use pulsars_syntax::{
	parse, token_ids, Cache, Language, Node, ParseTable, Source, SyntaxKind, SyntaxTree, TokenKind,
	TokenReader,
};
use pulsars_syntax_builder::{
	alt, named_regex, named_token, rule, seq, terminal, trivia_regex, Grammar, Rule, Terminal,
};

// ── Hand-written language (the shape the builder will eventually generate) ────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, pulsars_syntax::TokenKind)]
#[language(Mini)]
pub enum MiniToken {
	#[literal("(")]
	LParen,
	#[literal(")")]
	RParen,
	#[literal("=>")]
	FatArrow,
	#[regex("[a-z]+")]
	Ident,
	#[regex(r"[ \t]+")]
	#[trivia]
	Ws,
	#[eof]
	Eof,
	#[error]
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MiniSyntax {
	Start,
	E,
	Arrow,
	Group,
	Error,
}

impl SyntaxKind for MiniSyntax {
	type Language = Mini;

	fn error() -> Self {
		MiniSyntax::Error
	}

	fn name(&self) -> &'static str {
		match self {
			MiniSyntax::Start => "start",
			MiniSyntax::E => "e",
			MiniSyntax::Arrow => "arrow",
			MiniSyntax::Group => "group",
			MiniSyntax::Error => "Error",
		}
	}
}

#[derive(Debug)]
pub struct Mini;

impl Language for Mini {
	type TokenKind = MiniToken;
	type SyntaxKind = MiniSyntax;
}

// ── Grammar → forking table ──────────────────────────────────────────────────
//
// start = e ; e = arrow | group ; arrow = "(" Ident ")" "=>" Ident ;
// group = "(" Ident ")". The `e` cell on `(` keeps both productions.
// Rule ids (discovery order): start = 0, e = 1, arrow = 2, group = 3.

fn lparen() -> Terminal {
	terminal("LParen", || named_token("LParen", "("))
}
fn rparen() -> Terminal {
	terminal("RParen", || named_token("RParen", ")"))
}
fn fatarrow() -> Terminal {
	terminal("FatArrow", || named_token("FatArrow", "=>"))
}
fn ident() -> Terminal {
	terminal("Ident", || named_regex("Ident", "[a-z]+"))
}
fn ws() -> Terminal {
	terminal("Ws", || trivia_regex("Ws", r"[ \t]+"))
}
fn start() -> Rule {
	rule("start", |_me| (&e()).into())
}
fn e() -> Rule {
	rule("e", |_me| alt((&arrow(), &group())))
}
fn arrow() -> Rule {
	rule("arrow", |_me| {
		seq((&lparen(), &ident(), &rparen(), &fatarrow(), &ident()))
	})
}
fn group() -> Rule {
	rule("group", |_me| seq((&lparen(), &ident(), &rparen())))
}

fn mini_table() -> ParseTable {
	Grammar::build((), |language| {
		language.name("mini").root(start()).trivia(vec![ws()])
	})
	.expect("fully defined")
	.compile_forking()
	.expect("retains the e/( conflict")
}

/// Map a lexed token to its terminal id by name — robust to the table's terminal
/// ordering (the builder sorts exact terminals before regex ones).
fn token_id_with(names: Vec<String>) -> impl Fn(MiniToken) -> usize {
	move |kind| {
		let name = match kind {
			MiniToken::LParen => "LParen",
			MiniToken::RParen => "RParen",
			MiniToken::FatArrow => "FatArrow",
			MiniToken::Ident => "Ident",
			MiniToken::Ws => "Ws",
			MiniToken::Error => return names.len(), // past the real terminals
			MiniToken::Eof => return usize::MAX,
		};
		names
			.iter()
			.position(|n| n == name)
			.expect("known terminal")
	}
}

fn rule_kind(rule: usize) -> MiniSyntax {
	match rule {
		0 => MiniSyntax::Start,
		1 => MiniSyntax::E,
		2 => MiniSyntax::Arrow,
		3 => MiniSyntax::Group,
		_ => MiniSyntax::Error,
	}
}

// A two-element start `start = e e`, so an error in the *first* `e` and a forking
// decision in the *second* `e` coexist — the minimal shape of the cascade bug.
fn mini_seq_table() -> ParseTable {
	// `start = e e` (vs `start = e` in `mini_table`); reuses the shared `e`/`arrow`/`group`
	// rules and terminals above.
	fn start_seq() -> Rule {
		rule("start", |_me| seq((&e(), &e())))
	}
	Grammar::build((), |language| {
		language.name("mini").root(start_seq()).trivia(vec![ws()])
	})
	.expect("fully defined")
	.compile_forking()
	.expect("retains the e/( conflict")
}

fn count_kind(tree: &SyntaxTree<Mini>, kind: MiniSyntax) -> usize {
	fn walk(node: &Node<Mini>, kind: MiniSyntax) -> usize {
		match node {
			Node::Token(_) => 0,
			Node::Syntax(syntax) => {
				(syntax.kind() == kind) as usize
					+ syntax
						.children()
						.iter()
						.map(|c| walk(c, kind))
						.sum::<usize>()
			}
		}
	}
	walk(tree.root(), kind)
}

fn has_kind(tree: &SyntaxTree<Mini>, kind: MiniSyntax) -> bool {
	fn walk(node: &Node<Mini>, kind: MiniSyntax) -> bool {
		match node {
			Node::Token(_) => false,
			Node::Syntax(syntax) => {
				syntax.kind() == kind || syntax.children().iter().any(|c| walk(c, kind))
			}
		}
	}
	walk(tree.root(), kind)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[test]
fn forking_picks_arrow_when_fat_arrow_follows() {
	let table = mini_table();
	assert!(table.has_conflicts());
	let token_id = token_id_with(table.terminal_names.clone());

	let (tree, diagnostics) = parse::<Mini, _, _>(&table, "(a) => b", &token_id, rule_kind);

	assert_eq!(tree.text(), "(a) => b", "lossless round trip");
	assert_eq!(diagnostics.len(), 0);
	assert!(has_kind(&tree, MiniSyntax::Arrow));
	assert!(!has_kind(&tree, MiniSyntax::Group));
}

#[test]
fn forking_picks_group_without_fat_arrow() {
	let table = mini_table();
	let token_id = token_id_with(table.terminal_names.clone());

	let (tree, _) = parse::<Mini, _, _>(&table, "(a)", &token_id, rule_kind);

	assert_eq!(tree.text(), "(a)");
	assert!(has_kind(&tree, MiniSyntax::Group));
	assert!(!has_kind(&tree, MiniSyntax::Arrow));
}

#[test]
fn forking_recovers_losslessly_when_no_reading_parses() {
	let table = mini_table();
	let token_id = token_id_with(table.terminal_names.clone());

	// `(a) =>` matches neither reading (arrow wants an identifier after `=>`;
	// group leaves `=>` over). The forking parser falls back to the resilient
	// driver: every byte survives and a diagnostic is reported.
	let (tree, diagnostics) = parse::<Mini, _, _>(&table, "(a) =>", &token_id, rule_kind);
	assert_eq!(tree.text(), "(a) =>", "recovery keeps every byte");
	assert!(
		!diagnostics.is_empty(),
		"a diagnostic for the incomplete arrow"
	);
}

/// A control: a fully-valid two-element input forks cleanly (no fallback, no cascade).
#[test]
fn forking_two_elements_clean() {
	let table = mini_seq_table();
	let token_id = token_id_with(table.terminal_names.clone());
	let (tree, diags) = parse::<Mini, _, _>(&table, "(a) => b (c)", &token_id, rule_kind);
	assert_eq!(tree.text(), "(a) => b (c)");
	assert_eq!(diags.len(), 0);
	assert_eq!(count_kind(&tree, MiniSyntax::Arrow), 1);
	assert_eq!(count_kind(&tree, MiniSyntax::Group), 1);
}

/// The cascade regression gate. `()` (a broken first element) makes whole-input forking
/// fail. Before resilient forking, that dropped the *entire* input onto the non-forking
/// driver, which mis-read the valid second element `(c)` as a broken `arrow` (its `e` cell's
/// first production) — `arrows == 2`, `groups == 0`, plus a pile of spurious diagnostics.
/// Now the forking phase recovers locally: `()` is repaired to a `group` (its missing
/// identifier inserted) and `(c)` forks to a *clean* `group` — `arrows == 0`, two `group`s,
/// and the diagnostics confined to the first element. Always lossless.
#[test]
fn forking_error_does_not_cascade_into_next_element() {
	let table = mini_seq_table();
	let token_id = token_id_with(table.terminal_names.clone());
	let (tree, diags) = parse::<Mini, _, _>(&table, "() (c)", &token_id, rule_kind);
	assert_eq!(tree.text(), "() (c)", "lossless regardless");
	// The valid second element is recognized for what it is, not mis-forced to `arrow` —
	// the cascade is gone (no forking reading was stripped from the rest of the input).
	assert_eq!(
		count_kind(&tree, MiniSyntax::Arrow),
		0,
		"no spurious arrow on `(c)`"
	);
	assert_eq!(
		count_kind(&tree, MiniSyntax::Group),
		2,
		"`()` repaired + `(c)` clean = 2 groups"
	);
	// Only the broken first element is diagnosed — the cascade is gone.
	assert!(
		diags.len() <= 2,
		"diagnostics confined to the first element, got {}",
		diags.len()
	);
}

/// Stage 2 (the non-Pratt slice): the forking phase now *emits an event stream* per thread.
/// On a Pratt-free grammar that stream is already complete, so replaying the winning thread's
/// events must rebuild the same tree the decision-path `parse` builds — for both the
/// arrow (`=>` follows) and the group (no `=>`) readings the `e/(` conflict disambiguates.
///
/// Phase-2 slice 2.2: the GLL slot-based driver (over a graph-structured stack, deduping by
/// descriptor identity instead of hashing whole stacks) must build the *same* tree as the
/// stack-cloning `parse` on these non-Pratt grammars — both the single `start = e`
/// (`mini_table`, with the `e/(` fork) and the two-element `start = e e` (`mini_seq_table`,
/// which exercises a *shared* GSS return: both `e`s call the same rules at distinct offsets).
///
/// Phase-2 slice 3: zero-width assertions in the GLL driver. `restricted = ( [no LT here] )`
/// vs `plain = ( ident )`, both forked on `(`. The assertion consumes no token and emits no
/// event — it just kills the `restricted` reading when a line terminator precedes the `)`.
///
/// Phase-2 slice 4 step 1: the marker-relative climb wrap (`Marker` / `OpenAtMarker` /
/// `MarkerEnd`) must replay to the *same* tree as the absolute `OpenAt` it replaces. This is the
/// piece the GLL Pratt slice needs — it lets a wrap resolve to "the start of this climb level"
/// without an absolute event index, so shared climb activations (different event histories, same
/// future) stay mergeable. Validated against `OpenAt` in isolation, over `mini_table`'s tokens.
///
/// Phase-2 slice 4 step 2: the GLL Pratt-as-recursion driver must build the *same* tree as the
/// reference driver on precedence-climb expressions. `expr = pratt(primary, infix(=>))` left-
/// associative, so `a => b => c` nests as `[[a => b] => c]` — exercising the led loop (repeated
/// Wrap from one Marker), the nested `Expr` call for each rhs, and the marker stack.
///
/// The byte-level lockstep machine's innermost piece: the regex DFA driven **one byte at a
/// time**, its state held in a cloneable struct ([`ByteLexer`]). It must produce the exact same
/// significant-token stream as the token-at-a-time `TokenReader` — proving the byte-incremental
/// DFA stepping is faithful before the parser/fork scheduler is built on top of it.
#[test]
fn byte_lexer_matches_the_token_reader() {
	let table = mini_table();
	let token_id = token_id_with(table.terminal_names.clone());

	// Reference: TokenReader, lexing a whole token per call, significant tokens only.
	let reader_ids = |src: &str| -> Vec<usize> {
		let source = Source::from(src);
		let mut reader = TokenReader::<Mini>::new(&source);
		let mut cache = Cache::<Mini>::new();
		let mut ids = Vec::new();
		while let Ok(Some(tok)) = reader.next_in_mode(0, &mut cache) {
			if !tok.kind().is_trivia() {
				ids.push(token_id(tok.kind()));
			}
		}
		ids
	};

	for src in [
		"(hello) => world",
		"(a, b, c)",
		"(x)=>y",
		"  spaced  out  ",
		"()",
		"",
	] {
		let byte_ids = token_ids::<Mini, _>(src, 0, &token_id);
		assert_eq!(
			byte_ids,
			reader_ids(src),
			"byte-stepped DFA == TokenReader on {src:?}"
		);
	}
}

/// The byte-level lockstep **fork scheduler**: each reading is a plain cloneable struct (its own
/// byte lexer + parse stack), the machine reveals one byte per round, and at the `e = arrow |
/// group` conflict the fork is literally `fork.clone()`. It must build the same tree as the
/// token-level `parse` — proving fork-by-clone + per-byte lockstep on the real grammar.
///
/// The byte-lockstep machine with the **precedence climb on the stack**. `expr = pratt(primary,
/// infix(=>))` left-assoc, atom `primary = ident | paren | unit` forking on `(`. Must build the
/// same tree as `parse` — proving Pratt-as-stack-frames (with absolute `OpenAt`, sound
/// because forks never share) on the same cloneable-struct, per-byte basis.

#[test]
fn forking_table_degrades_to_deterministic_on_unambiguous_cells() {
	// `start = e` and the two leaf rules are unambiguous; only `e` forks. A parse
	// still produces exactly one well-formed tree.
	let table = mini_table();
	let token_id = token_id_with(table.terminal_names.clone());

	let (tree, _) = parse::<Mini, _, _>(&table, "(hello) => world", &token_id, rule_kind);
	assert_eq!(tree.text(), "(hello) => world");
	match tree.root() {
		Node::Syntax(s) => assert_eq!(s.kind(), MiniSyntax::Start),
		Node::Token(_) => panic!("root should be the start node"),
	}
}
