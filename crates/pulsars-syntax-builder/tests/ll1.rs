use pulsars_syntax_builder::{
	alt, category, named, named_regex, named_token, no_break_before, node, repeat, rule, seq,
	terminal, CategoryMemberError, CategoryMemberShape, Grammar, LanguageError, ParseTable, Rule,
	Terminal,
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
	rule("expr", |_me| {
		seq((&term(), repeat(seq((&plus(), &term())))))
	})
}
fn term() -> Rule {
	rule("term", |_me| {
		alt((&number(), seq((&lparen(), &expr(), &rparen()))))
	})
}

fn calc_table() -> ParseTable {
	Grammar::build((), |language| language.name("calc").root(expr()))
		.expect("calc grammar should be fully defined")
		.compile()
		.expect("calc grammar should be LL(1)")
}

/// The lossless invariant: every input terminal is consumed by exactly one
/// `Advance` (in a normal node or an error node), so no source is ever dropped.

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
fn a_wrong_version_byte_is_rejected() {
	// The version byte follows the 4-byte magic. A serialized table from a different
	// format version must be refused rather than misread as the current layout — the
	// exact case the `VERSION` guard exists for (bump `VERSION` on any format change).
	let mut bytes = calc_table().serialize();
	let bad_version = bytes[4].wrapping_add(1);
	bytes[4] = bad_version;
	assert!(matches!(
		ParseTable::deserialize(&bytes),
		Err(pulsars_syntax_builder::DeserializeError::UnknownVersion(v)) if v == bad_version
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
			assert!(collisions
				.iter()
				.all(|c| c.roles == vec!["item".to_owned(), "items".to_owned()]));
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
			seq((repeat(named("items", &item())), named("push-item", &item())))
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

#[test]
fn unsupported_category_members_are_rejected_during_build() {
	fn word() -> Terminal {
		terminal("word", || named_regex("word", "[a-z]+"))
	}
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn value() -> Rule {
		rule("value", |_me| category((&word(), seq((&word(), &item())))))
	}

	let result = Grammar::build((), |language| {
		language.name("invalid-category").root(value())
	});

	match result {
		Err(LanguageError::InvalidCategoryMembers(errors)) => assert_eq!(
			errors,
			vec![
				CategoryMemberError {
					category: "value".to_owned(),
					member_index: 0,
					shape: CategoryMemberShape::Terminal,
				},
				CategoryMemberError {
					category: "value".to_owned(),
					member_index: 1,
					shape: CategoryMemberShape::Sequence,
				},
			]
		),
		Err(other) => panic!("expected InvalidCategoryMembers, got {other:?}"),
		Ok(_) => panic!("expected InvalidCategoryMembers, got Ok"),
	}
}

#[test]
fn a_category_cannot_be_nested_inside_another_expression() {
	fn word() -> Terminal {
		terminal("word", || named_regex("word", "[a-z]+"))
	}
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn root() -> Rule {
		rule("root", |_me| seq((&word(), category((&item(),)))))
	}

	let result = Grammar::build((), |language| language.name("nested-category").root(root()));

	match result {
		Err(LanguageError::NestedCategory(rule)) => assert_eq!(rule, "root"),
		Err(other) => panic!("expected NestedCategory, got {other:?}"),
		Ok(_) => panic!("expected NestedCategory, got Ok"),
	}
}

#[test]
fn guarded_and_nested_rule_categories_remain_valid() {
	fn word() -> Terminal {
		terminal("word", || named_regex("word", "[a-z]+"))
	}
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn guarded() -> Rule {
		rule("guarded", |_me| {
			category((seq((&no_break_before(), &item())),))
		})
	}
	fn value() -> Rule {
		rule("value", |_me| category((&guarded(),)))
	}

	let language = Grammar::build((), |language| {
		language.name("valid-categories").root(value())
	})
	.expect("guarded and nested rule categories are valid");
	let categories = language.categories();

	assert_eq!(
		categories
			.iter()
			.find(|(name, _)| name == "guarded")
			.expect("guarded category")
			.1,
		["item"]
	);
	assert_eq!(
		categories
			.iter()
			.find(|(name, _)| name == "value")
			.expect("outer category")
			.1,
		["item"]
	);
}

#[test]
fn category_member_role_overlap_is_rejected() {
	fn identifier() -> Terminal {
		terminal("Identifier", || named_regex("Identifier", "[a-z]+"))
	}
	fn integer() -> Terminal {
		terminal("Integer", || named_regex("Integer", "[0-9]+"))
	}
	fn equals() -> Terminal {
		terminal("Equals", || named_token("Equals", "="))
	}
	fn name() -> Rule {
		rule("name", |_me| (&identifier()).into())
	}
	fn integer_literal() -> Rule {
		rule("integer-literal", |_me| (&integer()).into())
	}
	fn expression() -> Rule {
		rule("expression", |_me| category((&name(), &integer_literal())))
	}
	fn definition() -> Rule {
		rule("definition", |_me| {
			seq((
				named("binding", &name()),
				&equals(),
				named("value", &expression()),
			))
		})
	}

	let result = Grammar::build((), |language| language.name("overlap").root(definition()));

	match result {
		Err(LanguageError::RoleSelectorOverlap(overlaps)) => {
			assert_eq!(overlaps.len(), 1);
			let overlap = &overlaps[0];
			assert_eq!(overlap.rule, "definition");
			assert_eq!(overlap.first_role, "binding");
			assert_eq!(overlap.first_target, "rule `name`");
			assert_eq!(overlap.second_role, "value");
			assert_eq!(overlap.second_target, "rule `expression`");
			assert_eq!(overlap.shared_kinds, ["name"]);
		}
		Err(other) => panic!("expected RoleSelectorOverlap, got {other:?}"),
		Ok(_) => panic!("expected RoleSelectorOverlap, got Ok"),
	}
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
