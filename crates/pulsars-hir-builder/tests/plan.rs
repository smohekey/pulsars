use pulsars_hir_builder::{
	category, lowering, named, with_config, AstNode, AstRole, AstTypeId, Cardinality, FieldValue,
	HirError, HirGenerateError, Input, Lowering, LoweringPlan, Many, NodeRoleTarget, One, Optional,
	RoleSource, TargetDefinition, TokenRoleTarget, Tokens,
};
use pulsars_syntax::Handle;

mod ast {
	pub struct Program;
	pub struct Command;
	pub struct LetCommand;
	pub struct Application;
	pub struct Expression;
	pub struct Word;
	pub struct Unused;
}

macro_rules! ast_type {
	($type:ty, $name:literal, $rust_name:literal) => {
		impl AstNode for $type {
			type Kind = ();
			type Editor = ();

			const AST_TYPE: AstTypeId = AstTypeId::new("fixture", $name);
			const RUST_NAME: &'static str = $rust_name;

			fn matches_kind(_kind: Self::Kind) -> bool {
				false
			}

			fn cast(_editor: &Self::Editor, _handle: Handle) -> Option<Self> {
				None
			}

			fn handle(&self) -> Handle {
				unreachable!("the symbolic fixture has no runtime handle")
			}

			fn editor(&self) -> &Self::Editor {
				&()
			}
		}
	};
}

ast_type!(ast::Program, "program", "Program");
ast_type!(ast::Command, "command", "Command");
ast_type!(ast::LetCommand, "let-command", "LetCommand");
ast_type!(ast::Application, "application", "Application");
ast_type!(ast::Expression, "expression", "Expression");
ast_type!(ast::Word, "word", "Word");
ast_type!(ast::Unused, "unused", "Unused");

mod roles {
	use super::*;

	macro_rules! node_role {
		($role:ident, $owner:ty, $node:ty, $cardinality:ty, $name:literal, $id:literal) => {
			pub enum $role {}
			impl AstRole for $role {
				type Owner = $owner;
				type Target = NodeRoleTarget<$node>;
				type Cardinality = $cardinality;
				const NAME: &'static str = $name;
				const RUST_NAME: &'static str = stringify!($role);
				const ID: pulsars_syntax::SyntaxRoleId = pulsars_syntax::SyntaxRoleId::new($id);
			}
		};
	}

	macro_rules! token_role {
		($role:ident, $owner:ty, $cardinality:ty, $name:literal, $id:literal) => {
			pub enum $role {}
			impl AstRole for $role {
				type Owner = $owner;
				type Target = TokenRoleTarget;
				type Cardinality = $cardinality;
				const NAME: &'static str = $name;
				const RUST_NAME: &'static str = stringify!($role);
				const ID: pulsars_syntax::SyntaxRoleId = pulsars_syntax::SyntaxRoleId::new($id);
			}
		};
	}

	node_role!(
		ProgramCommands,
		ast::Program,
		ast::Command,
		Many,
		"commands",
		5
	);
	node_role!(
		ProgramOptionalCommand,
		ast::Program,
		ast::Command,
		Optional,
		"optional-command",
		6
	);
	node_role!(
		ProgramRecursive,
		ast::Program,
		ast::Program,
		One,
		"recursive",
		7
	);
	node_role!(LetCommandName, ast::LetCommand, ast::Word, One, "name", 3);
	node_role!(
		LetCommandValues,
		ast::LetCommand,
		ast::Expression,
		Many,
		"values",
		4
	);
	node_role!(
		ApplicationCallee,
		ast::Application,
		ast::Expression,
		One,
		"callee",
		1
	);
	node_role!(
		ApplicationArguments,
		ast::Application,
		ast::Expression,
		Many,
		"arguments",
		0
	);
	token_role!(WordValue, ast::Word, One, "value", 11);
	token_role!(UnusedValue, ast::Unused, One, "value", 10);
	token_role!(ProgramValue, ast::Program, One, "value", 8);
	token_role!(ProgramWords, ast::Program, Many, "words", 9);
	token_role!(CommandValue, ast::Command, One, "value", 2);
}

// These traits have the shape emitted by syntax generation. Their generated
// role identities depend only on pulsars-syntax's neutral projection protocol.
trait ProgramRoles: RoleSource<roles::ProgramCommands> {
	fn commands(&self) -> <Self as RoleSource<roles::ProgramCommands>>::Output {
		<Self as RoleSource<roles::ProgramCommands>>::role(self)
	}
}

impl<Source> ProgramRoles for Source where Source: RoleSource<roles::ProgramCommands> {}

trait ProgramCardinalityRoles:
	RoleSource<roles::ProgramOptionalCommand> + RoleSource<roles::ProgramWords>
{
	fn optional_command(&self) -> <Self as RoleSource<roles::ProgramOptionalCommand>>::Output {
		<Self as RoleSource<roles::ProgramOptionalCommand>>::role(self)
	}

	fn words(&self) -> <Self as RoleSource<roles::ProgramWords>>::Output {
		<Self as RoleSource<roles::ProgramWords>>::role(self)
	}
}

impl<Source> ProgramCardinalityRoles for Source where
	Source: RoleSource<roles::ProgramOptionalCommand> + RoleSource<roles::ProgramWords>
{
}

trait ProgramRecursiveRole: RoleSource<roles::ProgramRecursive> {
	fn recursive(&self) -> <Self as RoleSource<roles::ProgramRecursive>>::Output {
		<Self as RoleSource<roles::ProgramRecursive>>::role(self)
	}
}

impl<Source> ProgramRecursiveRole for Source where Source: RoleSource<roles::ProgramRecursive> {}

trait LetCommandRoles: RoleSource<roles::LetCommandName> + RoleSource<roles::LetCommandValues> {
	fn name(&self) -> <Self as RoleSource<roles::LetCommandName>>::Output {
		<Self as RoleSource<roles::LetCommandName>>::role(self)
	}

	fn values(&self) -> <Self as RoleSource<roles::LetCommandValues>>::Output {
		<Self as RoleSource<roles::LetCommandValues>>::role(self)
	}
}

impl<Source> LetCommandRoles for Source where
	Source: RoleSource<roles::LetCommandName> + RoleSource<roles::LetCommandValues>
{
}

trait ApplicationRoles:
	RoleSource<roles::ApplicationCallee> + RoleSource<roles::ApplicationArguments>
{
	fn callee(&self) -> <Self as RoleSource<roles::ApplicationCallee>>::Output {
		<Self as RoleSource<roles::ApplicationCallee>>::role(self)
	}

	fn arguments(&self) -> <Self as RoleSource<roles::ApplicationArguments>>::Output {
		<Self as RoleSource<roles::ApplicationArguments>>::role(self)
	}
}

impl<Source> ApplicationRoles for Source where
	Source: RoleSource<roles::ApplicationCallee> + RoleSource<roles::ApplicationArguments>
{
}

trait WordRoles: RoleSource<roles::WordValue> {
	fn value(&self) -> <Self as RoleSource<roles::WordValue>>::Output {
		<Self as RoleSource<roles::WordValue>>::role(self)
	}
}

impl<Source> WordRoles for Source where Source: RoleSource<roles::WordValue> {}

trait UnusedRoles: RoleSource<roles::UnusedValue> {
	fn value(&self) -> <Self as RoleSource<roles::UnusedValue>>::Output {
		<Self as RoleSource<roles::UnusedValue>>::role(self)
	}
}

impl<Source> UnusedRoles for Source where Source: RoleSource<roles::UnusedValue> {}

trait ProgramValue: RoleSource<roles::ProgramValue> {
	fn value(&self) -> <Self as RoleSource<roles::ProgramValue>>::Output {
		<Self as RoleSource<roles::ProgramValue>>::role(self)
	}
}

impl<Source> ProgramValue for Source where Source: RoleSource<roles::ProgramValue> {}

trait CommandValue: RoleSource<roles::CommandValue> {
	fn value(&self) -> <Self as RoleSource<roles::CommandValue>>::Output {
		<Self as RoleSource<roles::CommandValue>>::role(self)
	}
}

impl<Source> CommandValue for Source where Source: RoleSource<roles::CommandValue> {}

fn program() -> Lowering {
	lowering("program", |program: Input<ast::Program>| {
		named("commands", program.commands().lower_with(command()))
	})
}

fn command() -> Lowering {
	lowering("command", |_command: Input<ast::Command>| {
		category((let_command(), application()))
	})
}

fn let_command() -> Lowering {
	lowering("let-command", |command: Input<ast::LetCommand>| {
		named("name", command.name().lower_with(name()))
			.named("values", command.values().lower_with(expression()))
	})
}

fn application() -> Lowering {
	lowering("application", |application: Input<ast::Application>| {
		named("callee", application.callee().lower_with(expression())).named(
			"arguments",
			application.arguments().lower_with(expression()),
		)
	})
}

fn expression() -> Lowering {
	lowering("expression", |_expression: Input<ast::Expression>| {
		category((name(), application()))
	})
}

fn name() -> Lowering {
	lowering("name", |name: Input<ast::Word>| {
		named("text", name.value().text())
	})
}

fn unused() -> Lowering {
	lowering("unused", |unused: Input<ast::Unused>| {
		named("text", unused.value().text())
	})
}

#[test]
fn builds_a_recursive_root_reachable_plan() {
	let hir = LoweringPlan::build((), |hir| {
		let _unreachable = unused();
		hir.name("fixture").root(program())
	})
	.unwrap();

	assert_eq!(hir.name(), "fixture");
	assert_eq!(hir.targets()[hir.root().0].name, "program");
	assert_eq!(
		hir
			.targets()
			.iter()
			.map(|target| target.name.as_str())
			.collect::<Vec<_>>(),
		[
			"program",
			"command",
			"let-command",
			"application",
			"name",
			"expression",
		]
	);

	let (_, program) = hir.target("program").unwrap();
	let TargetDefinition::Product(fields) = &program.definition else {
		panic!("program should be a product");
	};
	assert_eq!(fields.len(), 1);
	assert_eq!(fields[0].name, "commands");
	assert_eq!(fields[0].cardinality, Cardinality::Many);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Target { role, target }
			if role == "commands" && hir.targets()[target.0].name == "command"
	));

	let (_, command) = hir.target("command").unwrap();
	let TargetDefinition::Category(members) = &command.definition else {
		panic!("command should be a category");
	};
	assert_eq!(
		members
			.iter()
			.map(|member| hir.targets()[member.0].name.as_str())
			.collect::<Vec<_>>(),
		["let-command", "application"]
	);

	let (_, application) = hir.target("application").unwrap();
	let TargetDefinition::Product(fields) = &application.definition else {
		panic!("application should be a product");
	};
	assert_eq!(
		fields
			.iter()
			.map(|field| (&*field.name, field.cardinality))
			.collect::<Vec<_>>(),
		[
			("callee", Cardinality::One),
			("arguments", Cardinality::Many),
		]
	);
	assert!(fields.iter().all(|field| {
		matches!(
			&field.value,
			FieldValue::Target { target, .. }
				if hir.targets()[target.0].name == "expression"
		)
	}));
}

#[test]
fn renders_an_inspectable_deterministic_graph() {
	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(program())).unwrap();

	assert_eq!(
		hir.to_string(),
		concat!(
			"hir fixture root program\n",
			"target program <- fixture::program\n",
			"  commands: many command <- commands\n",
			"target command <- fixture::command\n",
			"  category: let-command application\n",
			"target let-command <- fixture::let-command\n",
			"  name: one name <- name\n",
			"  values: many expression <- values\n",
			"target application <- fixture::application\n",
			"  callee: one expression <- callee\n",
			"  arguments: many expression <- arguments\n",
			"target name <- fixture::word\n",
			"  text: one text <- value\n",
			"target expression <- fixture::expression\n",
			"  category: name application\n",
		)
	);
}

#[test]
fn reads_plan_configuration_without_putting_it_in_the_authoring_api() {
	struct Config {
		name: &'static str,
	}

	let hir = LoweringPlan::build(Config { name: "configured" }, |hir| {
		hir
			.name(with_config::<Config, _>(|config| config.name))
			.root(name())
	})
	.unwrap();

	assert_eq!(hir.name(), "configured");
}

#[test]
fn preserves_optional_node_and_many_token_cardinality() {
	fn cardinalities() -> Lowering {
		lowering("cardinalities", |program: Input<ast::Program>| {
			named(
				"optional-command",
				program.optional_command().lower_with(command()),
			)
			.named("words", program.words().text())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(cardinalities())).unwrap();
	let (_, target) = hir.target("cardinalities").unwrap();
	let TargetDefinition::Product(fields) = &target.definition else {
		panic!("cardinalities should be a product");
	};

	assert_eq!(
		fields
			.iter()
			.map(|field| (field.name.as_str(), field.cardinality))
			.collect::<Vec<_>>(),
		[
			("optional-command", Cardinality::Optional),
			("words", Cardinality::Many),
		]
	);
	assert!(matches!(
		&fields[1].value,
		FieldValue::Text { role } if role == "words"
	));

	let source = hir.generate().unwrap();
	syn::parse_file(&source).expect("cardinality fixture should generate valid Rust syntax");
	assert!(
		source.contains("optional_command: ::std::option::Option<Command>"),
		"{source}"
	);
	assert!(source.contains("pub fn optional_command(&self) -> ::std::option::Option<&Command>"));
	assert!(source.contains("words: ::std::sync::Arc<[::pulsars_hir::Text]>"));
	assert!(source.contains("pub fn words(&self) -> &[::pulsars_hir::Text]"));
}

#[test]
fn rejects_duplicate_product_fields() {
	fn duplicate() -> Lowering {
		lowering("duplicate", |word: Input<ast::Word>| {
			named("text", word.value().text()).named("text", word.value().text())
		})
	}

	let error = LoweringPlan::build((), |hir| hir.name("fixture").root(duplicate())).unwrap_err();

	assert_eq!(
		error,
		HirError::DuplicateField {
			target: "duplicate".into(),
			field: "text".into(),
		}
	);
}

#[test]
fn rejects_a_role_and_lowering_input_mismatch() {
	fn broken() -> Lowering {
		lowering("broken", |program: Input<ast::Program>| {
			named("commands", program.commands().lower_with(name()))
		})
	}

	let error = LoweringPlan::build((), |hir| hir.name("fixture").root(broken())).unwrap_err();

	assert_eq!(
		error,
		HirError::IncompatibleFieldInput {
			target: "broken".into(),
			field: "commands".into(),
			role_type: ast::Command::AST_TYPE,
			lowering_type: ast::Word::AST_TYPE,
		}
	);
}

#[test]
fn rejects_one_target_name_with_two_input_types() {
	fn first() -> Lowering {
		lowering("shared", |program: Input<ast::Program>| {
			named("text", program.value().text())
		})
	}

	fn conflicting() -> Lowering {
		lowering("shared", |command: Input<ast::Command>| {
			named("text", command.value().text())
		})
	}

	fn root() -> Lowering {
		lowering("root", |_program: Input<ast::Program>| {
			category((first(), conflicting()))
		})
	}

	let error = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap_err();

	assert_eq!(
		error,
		HirError::IncompatibleTargetInput {
			target: "shared".into(),
			first: ast::Program::AST_TYPE,
			second: ast::Command::AST_TYPE,
		}
	);
}

#[test]
fn rejects_a_repeated_category_member() {
	fn duplicate_category() -> Lowering {
		lowering("duplicate", |_command: Input<ast::Command>| {
			category((name(), name()))
		})
	}

	let error =
		LoweringPlan::build((), |hir| hir.name("fixture").root(duplicate_category())).unwrap_err();

	assert_eq!(
		error,
		HirError::DuplicateCategoryMember {
			target: "duplicate".into(),
			member: "name".into(),
		}
	);
}

// Keep the associated token type visible in this fixture: generated role traits
// expose it abstractly through RoleSource rather than naming builder internals.
fn _token_selection_shape(input: &Input<ast::Word>) -> Tokens<One> {
	input.value()
}

#[test]
fn generates_conventional_types_with_one_recursive_root() {
	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(program())).unwrap();
	let source = hir.generate().unwrap();

	syn::parse_file(&source).expect("generated HIR should be syntactically valid Rust");
	assert!(source.contains("pub struct Expression(::std::sync::Arc<ExpressionVariant>);"));
	assert!(source.contains("pub enum ExpressionVariant"));
	assert!(source.contains("pub struct Application"));
	assert!(source.contains("callee: Expression"));
	assert!(source.contains("arguments: ::std::sync::Arc<[Expression]>"));
	assert!(source.contains("pub fn application(value: Application) -> Self"));
	assert!(source.contains("pub enum HirTarget"));
	assert!(source.contains("pub enum HirField"));
	assert!(source.contains("pub const fn id(self) -> ::pulsars_hir::HirTargetId"));
	assert!(source.contains("pub const fn id(self) -> ::pulsars_hir::HirFieldId"));
}

#[test]
fn generation_is_independent_of_prior_helper_calls() {
	let direct = LoweringPlan::build((), |hir| hir.name("fixture").root(program())).unwrap();
	let prewarmed = LoweringPlan::build((), |hir| {
		let _ = expression();
		let _ = command();
		hir.name("fixture").root(program())
	})
	.unwrap();

	assert_eq!(direct.schema_fingerprint(), prewarmed.schema_fingerprint());
	assert_eq!(direct.generate().unwrap(), prewarmed.generate().unwrap());
}

#[test]
fn rejects_a_recursive_family_without_one_category_root() {
	fn recursive_product() -> Lowering {
		lowering("recursive-product", |program: Input<ast::Program>| {
			named(
				"recursive",
				program.recursive().lower_with(recursive_product()),
			)
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(recursive_product())).unwrap();

	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::UnsupportedRecursiveFamily {
			targets: vec!["recursive-product".into()],
			category_roots: Vec::new(),
		}
	);
}

#[test]
fn reports_names_that_cannot_generate_rust_identifiers() {
	fn invalid_target() -> Lowering {
		lowering("123", |word: Input<ast::Word>| {
			named("text", word.value().text())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(invalid_target())).unwrap();
	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::InvalidRustIdentifier { name: "123".into() }
	);

	fn invalid_field() -> Lowering {
		lowering("name", |word: Input<ast::Word>| {
			named("!!!", word.value().text())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(invalid_field())).unwrap();
	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::InvalidRustIdentifier {
			name: "name.!!!".into(),
		}
	);
}
