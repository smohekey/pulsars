//! Generated syntax for the multi-module compiler-framework example.

use std::{env, fs, path::Path};

use pulsars_syntax_builder::{
	call, category, infix, member, named, named_regex, named_token, node, pratt, repeat, rule, seq,
	terminal, trivia_regex, Grammar, Language, Rule, Terminal,
};

fn identifier() -> Terminal {
	terminal("Identifier", || {
		named_regex("Identifier", "[A-Za-z_][A-Za-z0-9_]*")
	})
}

fn integer() -> Terminal {
	terminal("Integer", || named_regex("Integer", "[0-9]+"))
}

fn import_keyword() -> Terminal {
	terminal("ImportKeyword", || named_token("ImportKeyword", "import"))
}

fn let_keyword() -> Terminal {
	terminal("LetKeyword", || named_token("LetKeyword", "let"))
}

fn equals() -> Terminal {
	terminal("Equals", || named_token("Equals", "="))
}

fn semicolon() -> Terminal {
	terminal("Semicolon", || named_token("Semicolon", ";"))
}

fn plus() -> Terminal {
	terminal("Plus", || named_token("Plus", "+"))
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

fn comma() -> Terminal {
	terminal("Comma", || named_token("Comma", ","))
}

fn whitespace() -> Terminal {
	terminal("Whitespace", || trivia_regex("Whitespace", r"[ \t\r\n]+"))
}

fn name() -> Rule {
	rule("name", |_me| seq((named("value", &identifier()),)))
}

fn binding_name() -> Rule {
	rule("binding-name", |_me| seq((named("value", &identifier()),)))
}

fn integer_literal() -> Rule {
	rule("integer-literal", |_me| seq((named("value", &integer()),)))
}

fn parenthesized() -> Rule {
	rule("parenthesized", |_me| {
		seq((&lparen(), named("value", &expression()), &rparen()))
	})
}

fn primary() -> Rule {
	rule("primary", |_me| {
		category((&integer_literal(), &name(), &parenthesized()))
	})
}

fn addition() -> Rule {
	node("addition")
}

fn call_expression() -> Rule {
	node("call-expression")
}

fn member_reference() -> Rule {
	node("member-reference")
}

fn expression() -> Rule {
	rule("expression", |_me| {
		pratt(
			&primary(),
			[
				infix(&plus(), &addition(), 5, 6),
				call(&lparen(), &comma(), &rparen(), &call_expression(), 9),
				member(&dot(), &identifier(), &member_reference(), 9),
			],
		)
	})
}

fn import() -> Rule {
	rule("import", |_me| {
		seq((&import_keyword(), named("path", &name()), &semicolon()))
	})
}

fn definition() -> Rule {
	rule("definition", |_me| {
		seq((
			&let_keyword(),
			named("name", &binding_name()),
			&equals(),
			named("value", &expression()),
			&semicolon(),
		))
	})
}

fn module() -> Rule {
	rule("module", |_me| {
		seq((
			repeat(named("imports", &import())),
			repeat(named("definitions", &definition())),
		))
	})
}

fn modules() -> Language {
	Grammar::build((), |language| {
		language
			.name("modules")
			.root(module())
			.trivia(vec![whitespace()])
	})
	.expect("the modules grammar is well-formed")
}

fn role_free_syntax_tree() -> Language {
	fn syntax_tree() -> Rule {
		rule("syntax-tree", |_me| (&identifier()).into())
	}

	Grammar::build((), |language| {
		language.name("role-free").root(syntax_tree())
	})
	.expect("the role-free grammar is well-formed")
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	let language = modules();
	fs::write(
		out.join("modules.rs"),
		language.generate().expect("the modules grammar is LL(1)"),
	)
	.expect("write generated language");
	fs::write(out.join("modules_ast.rs"), language.generate_ast()).expect("write generated AST");

	let role_free = role_free_syntax_tree();
	fs::write(
		out.join("role_free.rs"),
		role_free
			.generate()
			.expect("the role-free grammar is LL(1)"),
	)
	.expect("write generated role-free language");
	fs::write(out.join("role_free_ast.rs"), role_free.generate_ast())
		.expect("write generated role-free AST");

	println!("cargo::rerun-if-changed=build.rs");
}
