//! The `pratt` rule type end-to-end through the builder: a small arithmetic grammar
//! compiles to a table carrying a `PrattSpec`, and driving it produces a **flat**
//! tree keyed by operator (`binary`/`unary`) — no precedence-tier wrapper nodes.
//!
//! Driven over a fixed id stream (no lexer) so the test stays in the builder crate;
//! the lossless-source path is exercised once a `pratt` rule is wired into a
//! generated language.

use pulsars_syntax_builder::{
	alt, call, infix, member, named_regex, named_token, node, prefix, pratt, rule, seq, terminal,
	ternary, trivia_regex, Cardinality, Event, Grammar, Language, ParseTable, RoleSlot, RoleTarget,
	Rule,
	Terminal,
};

fn id(names: &[String], name: &str) -> usize {
	names
		.iter()
		.position(|n| n == name)
		.unwrap_or_else(|| panic!("no `{name}` in {names:?}"))
}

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
fn multiplication_binds_tighter_than_addition_flatly() {
	let table = arithmetic();
	let number = id(&table.terminal_names, "number");
	let plus = id(&table.terminal_names, "plus");
	let star = id(&table.terminal_names, "star");
	let binary = id(&table.rule_names, "binary");

	// `number + number * number` ⇒ binary(number, +, binary(number, *, number)).
	let events = table.parse([number, plus, number, star, number]);
	assert_eq!(
		events,
		vec![
			Event::Open(binary),
			Event::Advance { mode: 0, rekind: None }, // number
			Event::Advance { mode: 0, rekind: None }, // +
			Event::Open(binary),
			Event::Advance { mode: 0, rekind: None }, // number
			Event::Advance { mode: 0, rekind: None }, // *
			Event::Advance { mode: 0, rekind: None }, // number
			Event::Close,
			Event::Close,
		]
	);
}

#[test]
fn prefix_operator_produces_a_unary_node() {
	let table = arithmetic();
	let number = id(&table.terminal_names, "number");
	let bang = id(&table.terminal_names, "bang");
	let unary = id(&table.rule_names, "unary");

	// `! number` ⇒ unary(!, number).
	let events = table.parse([bang, number]);
	assert_eq!(
		events,
		vec![Event::Open(unary), Event::Advance { mode: 0, rekind: None }, Event::Advance { mode: 0, rekind: None }, Event::Close]
	);
}

#[test]
fn left_associativity_falls_out_of_binding_powers() {
	let table = arithmetic();
	let number = id(&table.terminal_names, "number");
	let plus = id(&table.terminal_names, "plus");
	let binary = id(&table.rule_names, "binary");

	// `number + number + number` ⇒ binary(binary(_, +, _), +, _).
	let events = table.parse([number, plus, number, plus, number]);
	assert_eq!(
		events,
		vec![
			Event::Open(binary),
			Event::Open(binary),
			Event::Advance { mode: 0, rekind: None },
			Event::Advance { mode: 0, rekind: None },
			Event::Advance { mode: 0, rekind: None },
			Event::Close,
			Event::Advance { mode: 0, rekind: None },
			Event::Advance { mode: 0, rekind: None },
			Event::Close,
		]
	);
}

#[test]
fn node_rules_are_not_rejected_as_undefined() {
	// `binary`/`unary` have no body but compile fine — they're defined by being
	// Pratt operators' products. (A genuinely undefined rule still errors.)
	let _ = arithmetic();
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

#[test]
fn the_value_view_wit_has_a_category_variant() {
	let wit = with_mixfix().generate_value_view_wit("pulsars:test");

	// The `expr` category is a WIT `variant` over its members: a member with roles
	// carries its record, an atom (`primary`, no roles) carries the weak `node`.
	assert!(wit.contains("variant expr {"), "expr variant:\n{wit}");
	assert!(wit.contains("primary(node),"), "atom arm carries node");
	assert!(wit.contains("binary(binary),"), "record arm carries the record");
	assert!(wit.contains("call(call),"));
	assert!(wit.contains("as-expr: func(n: borrow<node>) -> option<expr>;"));
	// The per-kind records + casts are still there.
	assert!(wit.contains("record binary {"));
	assert!(wit.contains("as-binary: func(n: borrow<node>) -> option<binary>;"));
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
	assert!(ast.contains("fn push_argument("), "expected push_argument:\n{ast}");

	// A plural role name is singularized, exactly as a `named()` role would be.
	let ast = generated_ast_with_operands("arguments", None);
	assert!(ast.contains("fn arguments("), "read accessor keeps the plural");
	assert!(ast.contains("fn push_argument("), "mutator singularizes:\n{ast}");
}

#[test]
fn an_explicit_pratt_singular_overrides_the_heuristic() {
	// `axis` is corrupted to `axi` by heuristic singularization, so the author states
	// the item name — `PrattRole::singular`, the Pratt analogue of `named_as`.
	let ast = generated_ast_with_operands("axes", Some("axis"));
	assert!(ast.contains("fn axes("), "read accessor keeps the role name");
	assert!(ast.contains("fn push_axis("), "expected push_axis:\n{ast}");
	assert!(!ast.contains("push_axi("), "heuristic singular must not leak through");
}
