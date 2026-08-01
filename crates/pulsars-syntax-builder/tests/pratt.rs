//! The `pratt` rule type end-to-end through the builder: a small arithmetic grammar
//! compiles to a table carrying a `PrattSpec`, and driving it produces a **flat**
//! tree keyed by operator (`binary`/`unary`) — no precedence-tier wrapper nodes.
//!
//! Driven over a fixed id stream (no lexer) so the test stays in the builder crate;
//! the lossless-source path is exercised once a `pratt` rule is wired into a
//! generated language.

use pulsars_syntax_builder::{
	alt, call, infix, member, named_regex, named_token, node, postfix, pratt, prefix, rule, seq,
	terminal, ternary, trivia_regex, Cardinality, Grammar, Language, LanguageError, ParseTable,
	RoleSlot, RoleTarget, Rule, Terminal,
};

/// `expr = pratt(number, ! prefix, + / * infix)`. `*` binds tighter than `+`; both
/// left-assoc. Atoms are bare `number` tokens.
fn arithmetic() -> ParseTable {
	fn number() -> Terminal {
		terminal("number", || named_regex("number", "[0-9]+"))
	}
	fn ws() -> Terminal {
		terminal("ws", || trivia_regex("ws", "[ \\t]+"))
	}
	fn plus() -> Terminal {
		terminal("plus", || named_token("plus", "+"))
	}
	fn star() -> Terminal {
		terminal("star", || named_token("star", "*"))
	}
	fn bang() -> Terminal {
		terminal("bang", || named_token("bang", "!"))
	}
	fn binary() -> Rule {
		node("binary")
	}
	fn unary() -> Rule {
		node("unary")
	}
	fn expr() -> Rule {
		rule("expr", |_me| {
			pratt(
				&number(),
				[
					prefix(&bang(), &unary(), 9),
					infix(&plus(), &binary(), 5, 6),
					infix(&star(), &binary(), 7, 8),
				],
			)
		})
	}

	Grammar::build((), |language| {
		language.name("arith").root(expr()).trivia(vec![ws()])
	})
	.expect("valid grammar")
	.compile_forking()
	.expect("compiles (the node rules `binary`/`unary` are Pratt-defined)")
}

#[test]
fn node_rules_are_not_rejected_as_undefined() {
	// `binary`/`unary` have no body but compile fine — they're defined by being
	// Pratt operators' products. (A genuinely undefined rule still errors.)
	let _ = arithmetic();
}

#[test]
fn a_pratt_nested_in_an_expression_is_reported_not_panicked() {
	// `pratt(...)` may only be a rule *body*. Nesting it inside another expression
	// (here a `seq`) type-checks but is malformed: the compiler must surface it as a
	// `LanguageError`, not the `unreachable!` panic it used to hit during normalization.
	fn number() -> Terminal {
		terminal("number", || named_regex("number", "[0-9]+"))
	}
	fn plus() -> Terminal {
		terminal("plus", || named_token("plus", "+"))
	}
	fn binary() -> Rule {
		node("binary")
	}
	fn expr() -> Rule {
		rule("expr", |_me| {
			seq((
				&number(),
				pratt(&number(), [infix(&plus(), &binary(), 5, 6)]),
			))
		})
	}

	let language =
		Grammar::build((), |language| language.name("x").root(expr())).expect("structurally valid");

	match language.compile() {
		Err(LanguageError::NestedPratt(rule)) => assert_eq!(rule, "expr"),
		Err(other) => panic!("expected NestedPratt, got {other:?}"),
		Ok(_) => panic!("expected NestedPratt, got Ok"),
	}
}

#[test]
fn malformed_public_pratt_roles_are_reported_before_runtime_indexing() {
	fn ident() -> Terminal {
		terminal("ident", || named_regex("ident", "[a-z]+"))
	}
	fn bang() -> Terminal {
		terminal("bang", || named_token("bang", "!"))
	}
	fn plus() -> Terminal {
		terminal("plus", || named_token("plus", "+"))
	}
	fn unary() -> Rule {
		node("unary")
	}
	fn binary() -> Rule {
		node("binary")
	}

	fn assert_invalid<T>(result: Result<T, LanguageError>, form: &str) {
		match result {
			Err(LanguageError::InvalidPrattRoleLayout(errors)) => {
				assert_eq!(errors.len(), 1);
				assert_eq!(errors[0].form, form);
			}
			Err(other) => panic!("expected InvalidPrattRoleLayout, got {other:?}"),
			Ok(_) => panic!("expected InvalidPrattRoleLayout, got Ok"),
		}
	}

	let prefix_language = Grammar::build((), |language| {
		let expr = rule("expr", |_me| {
			let mut operator = prefix(&bang(), &unary(), 9);
			operator.roles.pop();
			pratt(&ident(), [operator])
		});
		language.name("bad-prefix").root(expr)
	})
	.expect("malformed Pratt role layouts are compile-time errors");
	assert_invalid(prefix_language.compile(), "prefix");
	assert_invalid(prefix_language.compile_forking(), "prefix");
	assert_invalid(prefix_language.generate(), "prefix");

	let led_language = Grammar::build((), |language| {
		let expr = rule("expr", |_me| {
			let mut operator = infix(&plus(), &binary(), 5, 6);
			operator.roles.pop();
			pratt(&ident(), [operator])
		});
		language.name("bad-led").root(expr)
	})
	.expect("malformed Pratt role layouts are compile-time errors");
	assert_invalid(led_language.compile(), "infix");

	let wrong_slot_language = Grammar::build((), |language| {
		let expr = rule("expr", |_me| {
			let mut operator = postfix(&bang(), &unary(), 9);
			operator.roles[1].slot = RoleSlot::Operands;
			pratt(&ident(), [operator])
		});
		language.name("bad-slot").root(expr)
	})
	.expect("malformed Pratt role layouts are compile-time errors");
	assert_invalid(wrong_slot_language.compile(), "postfix");

	let reordered_language = Grammar::build((), |language| {
		let expr = rule("expr", |_me| {
			let mut operator = prefix(&bang(), &unary(), 9);
			operator.roles.swap(0, 1);
			pratt(&ident(), [operator])
		});
		language.name("reordered-slots").root(expr)
	})
	.expect("slot order is not part of the public Pratt role contract");
	reordered_language
		.compile()
		.expect("distinct slots are normalized before runtime lowering");
}

/// A richer grammar (mixfix operators) for asserting the synthesized roles.
fn with_mixfix() -> Language {
	fn ident() -> Terminal {
		terminal("Ident", || named_regex("Ident", "[A-Za-z_][A-Za-z0-9_]*"))
	}
	fn ws() -> Terminal {
		terminal("ws", || trivia_regex("ws", "[ \\t]+"))
	}
	fn plus() -> Terminal {
		terminal("plus", || named_token("plus", "+"))
	}
	fn question() -> Terminal {
		terminal("question", || named_token("question", "?"))
	}
	fn colon() -> Terminal {
		terminal("colon", || named_token("colon", ":"))
	}
	fn comma() -> Terminal {
		terminal("comma", || named_token("comma", ","))
	}
	fn dot() -> Terminal {
		terminal("dot", || named_token("dot", "."))
	}
	fn lparen() -> Terminal {
		terminal("lparen", || named_token("lparen", "("))
	}
	fn rparen() -> Terminal {
		terminal("rparen", || named_token("rparen", ")"))
	}
	fn binary() -> Rule {
		node("binary")
	}
	fn conditional() -> Rule {
		node("conditional")
	}
	fn call_node() -> Rule {
		node("call")
	}
	fn member_node() -> Rule {
		node("member")
	}
	fn primary() -> Rule {
		rule("primary", |_me| alt((&ident(), &paren())))
	}
	fn paren() -> Rule {
		rule("paren", |_me| seq((&lparen(), &expr(), &rparen())))
	}
	fn expr() -> Rule {
		rule("expr", |_me| {
			pratt(
				&primary(),
				[
					infix(&plus(), &binary(), 5, 6),
					ternary(&question(), &colon(), &conditional(), &conditional(), 4, 3),
					call(&lparen(), &comma(), &rparen(), &call_node(), 13),
					member(&dot(), &ident(), &member_node(), 13),
				],
			)
		})
	}

	Grammar::build((), |language| {
		language.name("mixfix").root(expr()).trivia(vec![ws()])
	})
	.expect("valid grammar")
}

#[test]
fn operator_nodes_get_synthesized_roles() {
	let lang = with_mixfix();
	let roles = lang.roles();
	let of = |name: &str| {
		roles
			.iter()
			.find(|(n, _)| n == name)
			.map(|(_, r)| r.clone())
			.unwrap_or_else(|| panic!("no roles for `{name}`"))
	};

	// `binary { lhs, operator, rhs }` — the operands are single sub-expressions of the
	// `expr` category; the operator is the kind-agnostic operator token (`+` vs `*`).
	let binary = of("binary");
	assert_eq!(
		binary.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
		["lhs", "operator", "rhs"]
	);
	assert!(matches!(&binary[0].target, RoleTarget::Rule(c) if c == "expr"));
	assert_eq!(binary[0].cardinality, Cardinality::One);
	assert_eq!(binary[1].target, RoleTarget::AnyToken);

	// `conditional { condition, consequent, alternate }`.
	assert_eq!(
		of("conditional")
			.iter()
			.map(|r| r.name.as_str())
			.collect::<Vec<_>>(),
		["condition", "consequent", "alternate"]
	);

	// `call { callee, argument }` — argument is `Many`.
	let call = of("call");
	let argument = call.iter().find(|r| r.name == "argument").unwrap();
	assert_eq!(argument.cardinality, Cardinality::Many);

	// `member { object, property }` — property is the name *token*.
	let member = of("member");
	let property = member.iter().find(|r| r.name == "property").unwrap();
	assert!(matches!(&property.target, RoleTarget::Terminal(t) if t == "Ident"));
}

// ── Collection-mutator naming for `Operands` roles ───────────────────────────

/// `expr = pratt(primary, call-like op with an `Operands` role named `name`)`,
/// optionally carrying an explicit singular. Returns the generated AST source.
fn generated_ast_with_operands(name: &str, singular: Option<&str>) -> String {
	fn ident() -> Terminal {
		terminal("Ident", || named_regex("Ident", "[A-Za-z_][A-Za-z0-9_]*"))
	}
	fn lparen() -> Terminal {
		terminal("lparen", || named_token("lparen", "("))
	}
	fn comma() -> Terminal {
		terminal("comma", || named_token("comma", ","))
	}
	fn rparen() -> Terminal {
		terminal("rparen", || named_token("rparen", ")"))
	}
	fn call_node() -> Rule {
		node("call")
	}
	fn primary() -> Rule {
		rule("primary", |_me| (&ident()).into())
	}

	let name = name.to_owned();
	let singular = singular.map(str::to_owned);

	Grammar::build((), |language| {
		let expr = rule("expr", |_me| {
			// A hand-built call operator, so the `Operands` role can carry an explicit
			// singular — the Pratt analogue of `named_as`.
			let mut op = call(&lparen(), &comma(), &rparen(), &call_node(), 13);
			for role in op.roles.iter_mut() {
				if matches!(role.slot, RoleSlot::Operands) {
					role.name = name.clone();
					role.singular = singular.clone();
				}
			}
			pratt(&primary(), [op])
		});
		language.name("d").root(expr)
	})
	.expect("valid grammar")
	.generate_ast()
}

#[test]
fn a_pratt_operands_role_singularizes_like_a_named_role() {
	// The built-in `argument` is already singular — the heuristic must leave it alone
	// rather than corrupting it (the claim `pratt_role` makes in its comment).
	let ast = generated_ast_with_operands("argument", None);
	assert!(
		ast.contains("fn push_argument("),
		"expected push_argument:\n{ast}"
	);

	// A plural role name is singularized, exactly as a `named()` role would be.
	let ast = generated_ast_with_operands("arguments", None);
	assert!(
		ast.contains("fn arguments("),
		"read accessor keeps the plural"
	);
	assert!(
		ast.contains("fn push_argument("),
		"mutator singularizes:\n{ast}"
	);
}

#[test]
fn an_explicit_pratt_singular_overrides_the_heuristic() {
	// `axis` is corrupted to `axi` by heuristic singularization, so the author states
	// the item name — `PrattRole::singular`, the Pratt analogue of `named_as`.
	let ast = generated_ast_with_operands("axes", Some("axis"));
	assert!(
		ast.contains("fn axes("),
		"read accessor keeps the role name"
	);
	assert!(ast.contains("fn push_axis("), "expected push_axis:\n{ast}");
	assert!(
		!ast.contains("push_axi("),
		"heuristic singular must not leak through"
	);
}
