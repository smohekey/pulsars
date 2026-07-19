use pulsars_syntax_builder::{
	alt, named, named_regex, named_token, node, repeat, rule, seq, terminal, Event, Grammar,
	LanguageError, ParseTable, Rule, Terminal,
};

/// Build the classic calculator grammar:
///
/// ```text
/// expr = term (Plus term)*
/// term = Number | LParen expr RParen
/// ```
///
/// Terminals are ordered exact-literals-before-regex (then discovery order),
/// giving ids: Plus = 0, LParen = 1, RParen = 2, Number = 3 (Number is the only
/// regex terminal, so it sorts last).
fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
}
fn lparen() -> Terminal {
	terminal("LParen", || named_token("LParen", "("))
}
fn rparen() -> Terminal {
	terminal("RParen", || named_token("RParen", ")"))
}
fn number() -> Terminal {
	terminal("Number", || named_regex("Number", r"\d+"))
}
fn expr() -> Rule {
	rule("expr", |_me| seq((&term(), repeat(seq((&plus(), &term()))))))
}
fn term() -> Rule {
	rule("term", |_me| alt((&number(), seq((&lparen(), &expr(), &rparen())))))
}

fn calc_table() -> ParseTable {
	Grammar::build((), |language| language.name("calc").root(expr()))
		.expect("calc grammar should be fully defined")
		.compile()
		.expect("calc grammar should be LL(1)")
}

const PLUS: usize = 0;
const LPAREN: usize = 1;
const RPAREN: usize = 2;
const NUMBER: usize = 3;

fn error_count(events: &[Event]) -> usize {
	events
		.iter()
		.filter(|e| matches!(e, Event::Diagnostic(_)))
		.count()
}

fn balanced(events: &[Event]) -> bool {
	let opens = events
		.iter()
		.filter(|e| matches!(e, Event::Open(_) | Event::OpenError))
		.count();
	let closes = events.iter().filter(|e| matches!(e, Event::Close)).count();
	opens == closes
}

fn advance_count(events: &[Event]) -> usize {
	events
		.iter()
		.filter(|e| matches!(e, Event::Advance { .. }))
		.count()
}

/// Nesting depth (of normal rule nodes) at which the first error node opens.
fn depth_at_first_open_error(events: &[Event]) -> Option<usize> {
	let mut depth = 0i32;
	for e in events {
		match e {
			Event::Open(_) => depth += 1,
			Event::OpenError => return Some(depth as usize),
			Event::Close => depth -= 1,
			_ => {}
		}
	}
	None
}

#[test]
fn parses_well_formed_input_without_errors() {
	let table = calc_table();

	// "0 + 0"
	let events = table.parse([NUMBER, PLUS, NUMBER]);
	assert_eq!(error_count(&events), 0, "{events:?}");
	assert!(balanced(&events));

	// "( 0 )"
	let events = table.parse([LPAREN, NUMBER, RPAREN]);
	assert_eq!(error_count(&events), 0, "{events:?}");
	assert!(balanced(&events));

	// "( 0 + ( 0 ) )"
	let events = table.parse([LPAREN, NUMBER, PLUS, LPAREN, NUMBER, RPAREN, RPAREN]);
	assert_eq!(error_count(&events), 0, "{events:?}");
	assert!(balanced(&events));
}

#[test]
fn malformed_input_recovers_with_errors() {
	let table = calc_table();

	// trailing '+' with no following term
	let input = [NUMBER, PLUS];
	let events = table.parse(input);
	assert!(error_count(&events) > 0);
	// resilient parser still produces a balanced tree
	assert!(balanced(&events));

	// unmatched '('
	let input = [LPAREN, NUMBER];
	let events = table.parse(input);
	assert!(error_count(&events) > 0);
	assert!(balanced(&events));
}

/// The lossless invariant: every input terminal is consumed by exactly one
/// `Advance` (in a normal node or an error node), so no source is ever dropped.
#[test]
fn recovery_never_drops_tokens() {
	let table = calc_table();

	let cases: &[&[usize]] = &[
		&[NUMBER, PLUS, NUMBER],       // well formed
		&[NUMBER, PLUS],               // trailing operator
		&[LPAREN, NUMBER],             // unmatched paren
		&[RPAREN, RPAREN, NUMBER],     // leading garbage
		&[NUMBER, NUMBER, NUMBER],     // trailing garbage after a complete parse
		&[PLUS, PLUS, LPAREN, RPAREN], // mostly garbage
	];

	for case in cases {
		let events = table.parse(case.iter().copied());
		assert_eq!(
			advance_count(&events),
			case.len(),
			"dropped a token for {case:?}"
		);
		assert!(balanced(&events), "unbalanced tree for {case:?}");
	}
}

#[test]
fn serialize_roundtrip_preserves_parsing() {
	let table = calc_table();
	let input = [LPAREN, NUMBER, PLUS, NUMBER, RPAREN];

	let original = table.parse(input);

	let bytes = table.serialize();
	let restored = ParseTable::deserialize(&bytes).expect("deserialize");
	let after = restored.parse(input);

	assert_eq!(original, after);
}

#[test]
fn bad_magic_is_rejected() {
	let mut bytes = calc_table().serialize();
	bytes[0] = b'X';
	assert!(matches!(
		ParseTable::deserialize(&bytes),
		Err(pulsars_syntax_builder::DeserializeError::BadMagic)
	));
}

#[test]
fn truncated_data_is_rejected() {
	let bytes = calc_table().serialize();
	let truncated = &bytes[..bytes.len() / 2];
	assert!(matches!(
		ParseTable::deserialize(truncated),
		Err(pulsars_syntax_builder::DeserializeError::UnexpectedEof)
	));
}

#[test]
fn undefined_rule_is_reported() {
	// `b` is a bodyless node never filled by a Pratt spec — a genuinely undefined rule.
	fn b() -> Rule {
		node("b")
	}
	fn a() -> Rule {
		rule("a", |_me| (&b()).into())
	}

	let result = Grammar::build((), |language| language.name("x").root(a()));

	match result {
		Err(LanguageError::UndefinedRules(names)) => assert_eq!(names, vec!["b".to_owned()]),
		Err(other) => panic!("expected UndefinedRules, got {other:?}"),
		Ok(_) => panic!("expected UndefinedRules, got Ok"),
	}
}

#[test]
fn colliding_singularized_role_names_are_rejected() {
	// A rule with two `Many` rule-roles `item` and `items`: both singularize to
	// `item`, so the generated AST would emit `push_item` twice. That must be a
	// grammar error, not a silent duplicate-method compile failure downstream.
	fn word() -> Terminal {
		terminal("word", || named_regex("word", "[a-z]+"))
	}
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn list() -> Rule {
		rule("list", |_me| {
			seq((
				repeat(named("item", &item())),
				repeat(named("items", &item())),
			))
		})
	}

	let result = Grammar::build((), |language| language.name("l").root(list()));

	match result {
		Err(LanguageError::RoleNameCollision(collisions)) => {
			// The two roles collide on all three collection mutators.
			assert!(collisions.iter().all(|c| c.rule == "list"));
			assert!(
				collisions
					.iter()
					.all(|c| c.roles == vec!["item".to_owned(), "items".to_owned()])
			);
			let methods: Vec<&str> = collisions.iter().map(|c| c.method.as_str()).collect();
			assert_eq!(methods, vec!["push_item", "insert_item", "remove_item"]);
		}
		Err(other) => panic!("expected RoleNameCollision, got {other:?}"),
		Ok(_) => panic!("expected RoleNameCollision, got Ok"),
	}
}

#[test]
fn mutator_colliding_with_another_accessor_is_rejected() {
	// A `Many` role `items` generates `push_item`; a sibling role literally named
	// `push-item` reads as an accessor `push_item`. Different role kinds, same
	// generated method — the check must still catch it.
	fn word() -> Terminal {
		terminal("word", || named_regex("word", "[a-z]+"))
	}
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn list() -> Rule {
		rule("list", |_me| {
			seq((
				repeat(named("items", &item())),
				named("push-item", &item()),
			))
		})
	}

	let result = Grammar::build((), |language| language.name("l").root(list()));

	match result {
		Err(LanguageError::RoleNameCollision(collisions)) => {
			assert!(collisions.iter().any(|c| c.method == "push_item"
				&& c.roles.contains(&"items".to_owned())
				&& c.roles.contains(&"push-item".to_owned())));
		}
		Err(other) => panic!("expected RoleNameCollision, got {other:?}"),
		Ok(_) => panic!("expected RoleNameCollision, got Ok"),
	}
}

/// `program = pair | CLOSE` ; `pair = OPEN X Y`. When parsing a broken `pair`,
/// a stray `CLOSE` is *not* a structural anchor (nothing pending expects it
/// once we've committed to `pair`), so without an annotation it is skipped as
/// garbage inside `pair`. Annotating `pair` with `CLOSE` makes it a sync point,
/// so `pair` bails and `CLOSE` lands at the top level.
fn recovery_anchor_table(annotate: bool) -> ParseTable {
	fn close() -> Terminal {
		terminal("CLOSE", || named_token("CLOSE", "}"))
	}
	fn open() -> Terminal {
		terminal("OPEN", || named_token("OPEN", "{"))
	}
	fn x() -> Terminal {
		terminal("X", || named_token("X", "x"))
	}
	fn y() -> Terminal {
		terminal("Y", || named_token("Y", "y"))
	}
	fn program() -> Rule {
		rule("program", |_me| alt((&pair(), &close())))
	}
	fn pair() -> Rule {
		rule("pair", |_me| seq((&open(), &x(), &y())))
	}

	Grammar::build((), |language| {
		// Annotate the memoized `pair` handle (recover_on takes `&self`); `root(program())`
		// references the same handle.
		if annotate {
			pair().recover_on([&close()]);
		}
		language.name("p").root(program())
	})
	.expect("fully defined")
	.compile()
	.expect("LL(1)")
}

#[test]
fn recovery_annotation_changes_sync_point() {
	// ids (discovery order): CLOSE = 0, OPEN = 1, X = 2, Y = 3
	let input = [1usize, 2, 0]; // OPEN X CLOSE  — Y is missing, then a stray CLOSE

	let plain = recovery_anchor_table(false).parse(input);
	let annotated = recovery_anchor_table(true).parse(input);

	// Both retain every token.
	assert_eq!(advance_count(&plain), input.len());
	assert_eq!(advance_count(&annotated), input.len());

	// Plain: CLOSE skipped as garbage inside `pair` (program > pair = depth 2).
	assert_eq!(depth_at_first_open_error(&plain), Some(2));
	// Annotated: `pair` bails on CLOSE, which is wrapped at the top level.
	assert_eq!(depth_at_first_open_error(&annotated), Some(0));
}

#[test]
fn first_first_conflict_is_reported() {
	// s = A B | A C  — both alternatives start with A, so the grammar is
	// ambiguous for LL(1) on lookahead A.
	fn a() -> Terminal {
		terminal("A", || named_token("A", "a"))
	}
	fn b() -> Terminal {
		terminal("B", || named_token("B", "b"))
	}
	fn c() -> Terminal {
		terminal("C", || named_token("C", "c"))
	}
	fn s() -> Rule {
		rule("s", |_me| alt((seq((&a(), &b())), seq((&a(), &c())))))
	}

	let result = Grammar::build((), |language| language.name("ambiguous").root(s()))
		.expect("grammar is fully defined")
		.compile();

	match result {
		Err(LanguageError::NotLl1(conflicts)) => {
			assert!(conflicts.iter().any(|c| c.rule == "s" && c.terminal == "A"));
		}
		Err(other) => panic!("expected NotLl1, got {other:?}"),
		Ok(_) => panic!("expected NotLl1, got Ok"),
	}
}

#[test]
fn forking_compile_retains_conflicts_as_multi_cells() {
	// `s = A B | A C` — the same first/first conflict, but compiled *allowing*
	// conflicts: the table keeps both productions in the `(s, A)` cell for the
	// forking parser, and round-trips through serialization.
	fn a() -> Terminal {
		terminal("A", || named_token("A", "a"))
	}
	fn b() -> Terminal {
		terminal("B", || named_token("B", "b"))
	}
	fn c() -> Terminal {
		terminal("C", || named_token("C", "c"))
	}
	fn s() -> Rule {
		rule("s", |_me| alt((seq((&a(), &b())), seq((&a(), &c())))))
	}

	let table = Grammar::build((), |language| language.name("forky").root(s()))
		.expect("fully defined")
		.compile_forking()
		.expect("forking compile retains the conflict instead of erroring");

	assert!(table.has_conflicts());

	// `A` is terminal id 0 (exact, discovery order); on lookahead `A`, rule `s`
	// (id 0) offers both productions.
	let both = table.lookup_all(0, 0);
	assert_eq!(both.len(), 2, "both A-led productions are viable on A");

	// Surviving the binary round-trip keeps the conflict cell intact.
	let restored = ParseTable::deserialize(&table.serialize()).expect("round trip");
	assert!(restored.has_conflicts());
	assert_eq!(restored.lookup_all(0, 0).len(), 2);
}

#[test]
fn forking_pda_disambiguates_by_running_both() {
	// `s = A B | A C`, conflict on `A`. The forking PDA forks on `A`, then the
	// reading whose second token mismatches dies; the survivor's events are
	// returned. Terminal ids: A = 0, B = 1, C = 2.
	fn a() -> Terminal {
		terminal("A", || named_token("A", "a"))
	}
	fn b() -> Terminal {
		terminal("B", || named_token("B", "b"))
	}
	fn c() -> Terminal {
		terminal("C", || named_token("C", "c"))
	}
	fn s() -> Rule {
		rule("s", |_me| alt((seq((&a(), &b())), seq((&a(), &c())))))
	}

	let table = Grammar::build((), |language| language.name("forky").root(s()))
		.expect("fully defined")
		.compile_forking()
		.expect("retains the conflict");

	// `A B` parses (via the first production); the event tree opens `s`, consumes
	// both tokens, and closes.
	assert_eq!(
		table.fork_parse([0, 1]),
		Some(vec![
			Event::Open(0),
			Event::Advance { mode: 0, rekind: None },
			Event::Advance { mode: 0, rekind: None },
			Event::Close
		])
	);
	// `A C` parses via the second production — same shape.
	assert_eq!(
		table.fork_parse([0, 2]),
		Some(vec![
			Event::Open(0),
			Event::Advance { mode: 0, rekind: None },
			Event::Advance { mode: 0, rekind: None },
			Event::Close
		])
	);
	// `A` alone (incomplete) and `A B C` (trailing input) accept under neither.
	assert_eq!(table.fork_parse([0]), None);
	assert_eq!(table.fork_parse([0, 1, 2]), None);
}

#[test]
fn is_ll1_reports_whether_the_grammar_forks() {
	// `generate` compiles conflicts rather than rejecting them, so it no longer tells a
	// grammar author whether their grammar stayed deterministic. `is_ll1` is that check,
	// meant to live in a test for a grammar that is supposed to be LL(1).
	fn ident() -> Terminal {
		terminal("Ident", || named_regex("Ident", "[a-z]+"))
	}
	fn lparen() -> Terminal {
		terminal("LParen", || named_token("LParen", "("))
	}
	fn rparen() -> Terminal {
		terminal("RParen", || named_token("RParen", ")"))
	}
	fn arrow_tok() -> Terminal {
		terminal("Arrow", || named_token("Arrow", "=>"))
	}

	// Distinct first tokens: one token of lookahead always decides.
	let deterministic = Grammar::build((), |language| {
		fn plain() -> Rule {
			rule("plain", |_me| alt((&ident(), &lparen())))
		}
		language.name("d").root(plain())
	})
	.expect("valid grammar");
	assert!(deterministic.is_ll1());

	// `(a)` and `(a) => b` are identical until the `=>`, so `(` cannot be decided.
	let ambiguous = Grammar::build((), |language| {
		fn arrow() -> Rule {
			rule("arrow", |_me| {
				seq((&lparen(), &ident(), &rparen(), &arrow_tok(), &ident()))
			})
		}
		fn paren() -> Rule {
			rule("paren", |_me| seq((&lparen(), &ident(), &rparen())))
		}
		fn group() -> Rule {
			rule("group", |_me| alt((&arrow(), &paren())))
		}
		language.name("a").root(group())
	})
	.expect("valid grammar");
	assert!(!ambiguous.is_ll1());

	// And the property that makes one entry point safe: when a grammar *is* LL(1),
	// compiling with conflicts retained yields the same table as rejecting them — so
	// routing `generate` through the forking compiler costs a deterministic grammar
	// nothing.
	assert_eq!(
		deterministic.compile().expect("LL(1)").serialize(),
		deterministic
			.compile_forking()
			.expect("compiles")
			.serialize(),
		"an LL(1) grammar must compile identically either way"
	);
}

#[test]
fn generate_strict_rejects_a_grammar_that_forks() {
	// The opt-in for a language that is meant to stay deterministic: same output as
	// `generate` whenever it succeeds, but an LL(1) conflict is an error rather than
	// something the parser silently absorbs at runtime.
	fn ident() -> Terminal {
		terminal("Ident", || named_regex("Ident", "[a-z]+"))
	}
	fn lparen() -> Terminal {
		terminal("LParen", || named_token("LParen", "("))
	}
	fn rparen() -> Terminal {
		terminal("RParen", || named_token("RParen", ")"))
	}
	fn arrow_tok() -> Terminal {
		terminal("Arrow", || named_token("Arrow", "=>"))
	}

	let deterministic = Grammar::build((), |language| {
		fn plain() -> Rule {
			rule("plain", |_me| alt((&ident(), &lparen())))
		}
		language.name("d").root(plain())
	})
	.expect("valid grammar");

	// Succeeding strictly must emit exactly what the permissive path emits.
	assert_eq!(
		deterministic.generate_strict().expect("LL(1)"),
		deterministic.generate().expect("compiles"),
		"strict and permissive generation must agree on an LL(1) grammar"
	);

	let ambiguous = Grammar::build((), |language| {
		fn arrow() -> Rule {
			rule("arrow", |_me| {
				seq((&lparen(), &ident(), &rparen(), &arrow_tok(), &ident()))
			})
		}
		fn paren() -> Rule {
			rule("paren", |_me| seq((&lparen(), &ident(), &rparen())))
		}
		fn group() -> Rule {
			rule("group", |_me| alt((&arrow(), &paren())))
		}
		language.name("a").root(group())
	})
	.expect("valid grammar");

	assert!(
		ambiguous.generate().is_ok(),
		"the permissive path accepts it"
	);
	let message = match ambiguous.generate_strict() {
		Err(error) => error.to_string(),
		Ok(_) => panic!("generate_strict must reject a grammar that forks"),
	};
	// The error names the conflict, rather than merely saying "not LL(1)".
	assert!(
		message.to_lowercase().contains("conflict") || message.contains("LParen"),
		"the error should identify what collides: {message}"
	);
}
