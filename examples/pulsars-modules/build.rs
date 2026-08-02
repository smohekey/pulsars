//! Typed syntax-to-HIR lowering for the multi-module compiler example.

use std::{env, fs, path::Path};

use pulsars_hir_builder::{
	category, exact, lowering, named, syntax, unit, Input, Lowering, LoweringPlan,
};
use pulsars_modules_syntax::ast::{
	self, AdditionRoles, CallExpressionRoles, DefinitionRoles, ImportRoles, ModuleRoles,
	ParenthesizedRoles,
};
use pulsars_modules_syntax::role_free::ast as role_free_ast;

fn module() -> Lowering {
	lowering("module", |_module: Input<ast::Module>| {
		category((module_body(),))
			.otherwise(error_module())
			.recover_with(error_module())
	})
}

fn module_body() -> Lowering {
	lowering("module-body", |module: Input<ast::Module>| {
		named("imports", module.imports().lower_with(import()))
			.named("definitions", module.definitions().lower_with(definition()))
			.propagate_failure()
	})
}

fn error_module() -> Lowering {
	lowering("error-module", |_module: Input<ast::Module>| unit())
}

fn fieldless() -> Lowering {
	lowering(
		"fieldless",
		|_syntax_tree: Input<role_free_ast::SyntaxTree>| unit(),
	)
}

fn import() -> Lowering {
	lowering("import", |import: Input<ast::Import>| {
		named("path", import.path().lower_with(name())).propagate_failure()
	})
}

fn definition() -> Lowering {
	lowering("definition", |definition: Input<ast::Definition>| {
		named("name", definition.name().lower_with(binding_name()))
			.named("value", definition.value().lower_with(expression()))
			.propagate_failure()
	})
}

fn binding_name() -> Lowering {
	lowering("binding-name", |name: Input<ast::BindingName>| syntax(name))
}

fn expression() -> Lowering {
	lowering("expression", |_expression: Input<ast::Expression>| {
		category((
			integer_literal(),
			name(),
			parenthesized(),
			addition(),
			call_expression(),
			member_reference(),
		))
		.otherwise(unknown_expression())
		.recover_with(unknown_expression())
	})
}

fn unknown_expression() -> Lowering {
	lowering(
		"unknown-expression",
		|_expression: Input<ast::Expression>| unit(),
	)
}

fn integer_literal() -> Lowering {
	lowering("integer-literal", |integer: Input<ast::IntegerLiteral>| {
		syntax(integer)
	})
}

fn name() -> Lowering {
	lowering("name", |name: Input<ast::Name>| syntax(name))
}

fn parenthesized() -> Lowering {
	lowering(
		"parenthesized",
		|parenthesized: Input<ast::Parenthesized>| {
			named("value", parenthesized.value().lower_with(expression())).propagate_failure()
		},
	)
}

fn addition() -> Lowering {
	lowering("addition", |addition: Input<ast::Addition>| {
		addition.operator().recognize(exact("+"), || {
			named("lhs", addition.lhs().lower_with(expression()))
				.named("rhs", addition.rhs().lower_with(expression()))
				.propagate_failure()
		})
	})
}

fn call_expression() -> Lowering {
	lowering("call-expression", |call: Input<ast::CallExpression>| {
		named("callee", call.callee().lower_with(expression()))
			.named("arguments", call.argument().lower_with(expression()))
			.propagate_failure()
	})
}

fn member_reference() -> Lowering {
	lowering("member-reference", |member: Input<ast::MemberReference>| {
		syntax(member)
	})
}

fn main() {
	let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
	let out = Path::new(&out_dir);

	let plan = LoweringPlan::build((), |hir| hir.name("modules").root(module()))
		.expect("the modules lowering plan is well-formed");
	fs::write(
		out.join("modules_hir.rs"),
		plan
			.generate()
			.expect("generate the modules HIR and lowerer"),
	)
	.expect("write generated HIR");

	let fieldless = LoweringPlan::build((), |hir| hir.name("fieldless").root(fieldless()))
		.expect("the fieldless lowering plan is well-formed");
	fs::write(
		out.join("fieldless_hir.rs"),
		fieldless
			.generate()
			.expect("generate the fieldless HIR and lowerer"),
	)
	.expect("write generated fieldless HIR");

	println!("cargo::rerun-if-changed=build.rs");
}
