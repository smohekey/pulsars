//! The generated typed-AST accessors for `Many` roles: the collection mutators
//! (`push_`/`insert_`/`remove_`) are named from the role's singular — the heuristic
//! singular of the role name by default, or an explicit item name via `named_as`.

use pulsars_syntax_builder::{
	category, named, named_as, named_regex, named_token, repeat, rule, seq, terminal, Grammar,
	LanguageError, Rule, Terminal,
};

fn word() -> Terminal {
	terminal("word", || named_regex("word", "[a-z]+"))
}

fn generated_ast(make_root: impl Fn() -> Rule) -> String {
	// Rule/terminal builders read an ambient grammar context, so the root must be
	// constructed inside `Grammar::build`.
	Grammar::build((), |language| language.name("d").root(make_root()))
		.expect("valid grammar")
		.generate_ast()
}

#[test]
fn generated_ast_uses_the_thread_safe_shared_editor() {
	fn document() -> Rule {
		rule("document", |_me| (&word()).into())
	}

	let ast = generated_ast(document);
	assert!(ast.contains("pub type Editor = SharedEditor<'static, super::D>;"));
	assert!(ast.contains("let editor: Editor = SharedEditor::new(editor);"));
	assert!(!ast.contains("Rc<RefCell"));
}

#[test]
fn role_free_syntax_tree_rules_keep_the_generated_support_api_compilable() {
	fn syntax_tree() -> Rule {
		rule("syntax-tree", |_me| (&word()).into())
	}

	let ast = generated_ast(syntax_tree);
	syn::parse_file(&ast).expect("generated AST should remain syntactically valid Rust");
	assert!(ast.contains("pub struct SyntaxTree"));
	assert!(ast.contains("pub const fn name(self) -> &'static str"));
	assert!(ast.contains("pub const fn owner(self) -> &'static str"));
	assert!(ast.contains("fn is_trivia_kind(_kind: &str) -> bool"));
	assert!(!ast.contains("SyntaxKind, SyntaxTree"));
	assert!(ast.contains(
		"fn root_from_tree(tree: ::pulsars_syntax::SyntaxTree<super::D>) -> Option<SyntaxTree>"
	));
}

#[test]
fn syntax_role_is_reserved_for_generated_ast_support() {
	fn plain() -> Rule {
		rule("syntax-role", |_me| (&word()).into())
	}
	fn member() -> Rule {
		rule("member", |_me| (&word()).into())
	}
	fn category_root() -> Rule {
		rule("syntax_role", |_me| category((&member(),)))
	}
	fn assert_reserved(make_root: fn() -> Rule, authored: &str) {
		match Grammar::build((), |language| language.name("d").root(make_root())) {
			Err(LanguageError::ReservedAstTypeName { rule, identifier }) => {
				assert_eq!(rule, authored);
				assert_eq!(identifier, "SyntaxRole");
			}
			Err(other) => panic!("expected a reserved AST type error, got {other:?}"),
			Ok(_) => panic!("{authored:?} should collide with generated AST support"),
		}
	}

	assert_reserved(plain, "syntax-role");
	assert_reserved(category_root, "syntax_role");
}

#[test]
fn compound_named_wrappers_are_transparent_to_generated_roles() {
	fn left() -> Terminal {
		terminal("left", || named_token("left", "a"))
	}
	fn right() -> Terminal {
		terminal("right", || named_token("right", "b"))
	}
	fn document() -> Rule {
		rule("document", |_me| {
			named(
				"group",
				seq((named("first", &left()), named("second", &right()))),
			)
		})
	}

	let language = Grammar::build((), |language| language.name("d").root(document()))
		.expect("compound named wrappers are a valid grammar shape");
	let roles = language.roles();
	assert_eq!(roles.len(), 1);
	assert_eq!(roles[0].0, "document");
	assert_eq!(
		roles[0]
			.1
			.iter()
			.map(|role| role.name.as_str())
			.collect::<Vec<_>>(),
		vec!["first", "second"]
	);
	language
		.compile()
		.expect("compound named wrapper must not require a generated role id");
	let ast = language.generate_ast();
	assert!(!ast.contains("DocumentGroup"));
}

#[test]
fn many_role_mutators_use_heuristic_singular() {
	fn command() -> Rule {
		rule("command", |_me| (&word()).into())
	}
	fn document() -> Rule {
		rule("document", |_me| repeat(named("commands", &command())))
	}

	let ast = generated_ast(document);
	assert!(
		ast.contains("fn commands("),
		"read accessor keeps the plural"
	);
	assert!(
		ast.contains("fn push_command("),
		"mutator singularizes: {ast}"
	);
	assert!(ast.contains("fn insert_command("));
	assert!(ast.contains("fn remove_command("));
}

#[test]
fn named_as_overrides_the_mutator_singular() {
	// `axis` is corrupted to `axi` by heuristic singularization; `named_as` lets the
	// author state the item name so the mutators read `push_axis`, not `push_axi`.
	fn axis() -> Rule {
		rule("axis", |_me| (&word()).into())
	}
	fn document() -> Rule {
		rule("document", |_me| repeat(named_as("axes", "axis", &axis())))
	}

	let ast = generated_ast(document);
	assert!(
		ast.contains("fn axes("),
		"read accessor keeps the role name"
	);
	assert!(
		ast.contains("fn push_axis("),
		"explicit item name is used: {ast}"
	);
	assert!(ast.contains("fn insert_axis("));
	assert!(ast.contains("fn remove_axis("));
	assert!(
		!ast.contains("push_axi("),
		"heuristic singular must not leak through"
	);
}

#[test]
fn mutator_names_are_fixed_at_grammar_construction() {
	// The reason roles are resolved once in `Language::new` rather than re-derived in
	// codegen: `pluralizer`'s inflection rules are a mutable *global*. If codegen
	// re-ran inflection, a process that registered a rule after the grammar was
	// validated would generate method names the collision check never saw — an AST
	// that fails to compile, from a grammar that passed validation.
	//
	// Uses a nonsense word so mutating the global cannot disturb other tests sharing
	// this process.
	fn quux() -> Rule {
		rule("quux", |_me| (&word()).into())
	}
	fn document() -> Rule {
		rule("document", |_me| repeat(named("quuxen", &quux())))
	}

	let grammar =
		Grammar::build((), |language| language.name("d").root(document())).expect("valid grammar");
	let before = grammar.generate_ast();

	// `quuxen` is not a plural anything knows about, so the heuristic leaves it alone.
	assert!(
		before.contains("fn push_quuxen("),
		"expected the unresolved-by-heuristic name:\n{before}"
	);

	pluralizer::add_irregular_rule("quux".to_owned(), "quuxen".to_owned());

	// Same grammar, re-generated after the global changed: names must not move.
	assert_eq!(
		grammar.generate_ast(),
		before,
		"generated AST changed after a global inflection rule was added"
	);

	// Non-vacuity control: the rule really did take effect, so the assertion above is
	// about caching rather than about the rule having been ignored.
	let after = Grammar::build((), |language| language.name("d").root(document()))
		.expect("valid grammar")
		.generate_ast();
	assert!(
		after.contains("fn push_quux("),
		"a grammar built *after* the rule should pick it up:\n{after}"
	);
}

#[test]
fn a_role_colliding_with_its_own_mutator_is_rejected() {
	// A role generates several methods, and they can collide with *each other*:
	// `named_as("push_item", "item", ..)` names the read accessor `push_item` and the
	// `Many` collection mutator `push_item` too. Attributing collisions by distinct role
	// name missed this — the grammar validated and the generated AST then failed to
	// compile with two `fn push_item`.
	fn item() -> Rule {
		rule("item", |_me| (&word()).into())
	}
	fn document() -> Rule {
		rule("document", |_me| {
			repeat(named_as("push_item", "item", &item()))
		})
	}

	let message = match Grammar::build((), |language| language.name("d").root(document())) {
		Err(error) => error.to_string(),
		Ok(_) => panic!("a role must not collide with its own mutator"),
	};
	assert!(
		message.contains("push_item"),
		"the message should name the colliding method: {message}"
	);
}

#[test]
fn role_ids_are_canonical_and_codegen_records_exact_rust_names() {
	fn document() -> Rule {
		rule("document", |_me| {
			seq((named("zeta", &word()), named("alpha", &word())))
		})
	}

	let ast = generated_ast(document);
	let alpha = ast
		.find("DocumentAlpha = 0")
		.expect("alpha receives the first canonical id");
	let zeta = ast
		.find("DocumentZeta = 1")
		.expect("zeta receives the second canonical id");
	assert!(alpha < zeta, "role enum is emitted in canonical order");
	assert!(ast.contains("const RUST_NAME: &'static str = \"Document\""));
	assert!(ast.contains("const RUST_NAME: &'static str = \"DocumentAlpha\""));
	assert!(
		ast.contains("pub const SYNTAX_SCHEMA_FINGERPRINT: ::pulsars_syntax::SyntaxSchemaFingerprint")
	);
	assert!(ast.contains("pub fn source_locations<SourceId>"));
}

#[test]
fn unreachable_helpers_do_not_change_the_syntax_schema() {
	fn unused() -> Rule {
		rule("unused", |_me| (&word()).into())
	}
	fn document() -> Rule {
		rule("document", |_me| named("value", &word()))
	}

	let direct =
		Grammar::build((), |language| language.name("d").root(document())).expect("valid grammar");
	let prewarmed = Grammar::build((), |language| {
		let _ = unused();
		language.name("d").root(document())
	})
	.expect("valid grammar");

	assert_eq!(
		direct.syntax_schema_fingerprint(),
		prewarmed.syntax_schema_fingerprint()
	);
	assert_eq!(direct.generate_ast(), prewarmed.generate_ast());
}
