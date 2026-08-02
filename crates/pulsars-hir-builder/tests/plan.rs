use pulsars_hir_builder::{
	capture_many, category, exact, lowering, named, syntax, unit, with_config, Article, AstNode,
	AstRole, AstTypeId, Cardinality, FailurePolicy, FieldValue, HirError, HirGenerateError, Input,
	Lowering, LoweringPlan, Many, NoMatchPolicy, NodeRoleTarget, One, Optional, Outcome,
	PatternElement, RoleSource, SequenceItem, TargetDefinition, TokenRoleTarget, Tokens,
};
use pulsars_syntax::{Handle, Language, Syntax, SyntaxKind, TokenKind, TokenMode};

#[derive(Debug)]
pub struct FixtureLanguage;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FixtureSyntax {
	Error,
}

impl SyntaxKind for FixtureSyntax {
	type Language = FixtureLanguage;

	fn error() -> Self {
		Self::Error
	}

	fn name(&self) -> &'static str {
		"Error"
	}
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FixtureToken {
	Eof,
	Error,
}

impl TokenKind for FixtureToken {
	type Language = FixtureLanguage;
	type DefaultMode = FixtureMode;

	fn eof() -> Self {
		Self::Eof
	}

	fn error() -> Self {
		Self::Error
	}

	fn name(&self) -> &'static str {
		match self {
			Self::Eof => "Eof",
			Self::Error => "Error",
		}
	}
}

pub struct FixtureMode;

impl TokenMode for FixtureMode {
	type Language = FixtureLanguage;

	fn dfa() -> &'static regex_automata::dfa::dense::DFA<&'static [u32]> {
		unreachable!("the symbolic fixture never lexes")
	}

	fn to_kind(_value: u32) -> FixtureToken {
		unreachable!("the symbolic fixture never lexes")
	}
}

impl Language for FixtureLanguage {
	type TokenKind = FixtureToken;
	type SyntaxKind = FixtureSyntax;
}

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
			type Language = FixtureLanguage;
			type Kind = FixtureSyntax;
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

			fn syntax(&self) -> Option<Syntax<Self::Language>> {
				None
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
	token_role!(ProgramWords, ast::Program, Many, "words", 9);
	token_role!(ProgramOperator, ast::Program, One, "operator", 10);

	pub enum ProgramSingularWords {}
	impl AstRole for ProgramSingularWords {
		type Owner = ast::Program;
		type Target = TokenRoleTarget;
		type Cardinality = One;
		const NAME: &'static str = "words";
		const RUST_NAME: &'static str = "ProgramWords";
		const ID: pulsars_syntax::SyntaxRoleId = pulsars_syntax::SyntaxRoleId::new(9);
	}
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
	RoleSource<roles::ProgramOptionalCommand>
	+ RoleSource<roles::ProgramWords>
	+ RoleSource<roles::ProgramOperator>
{
	fn optional_command(&self) -> <Self as RoleSource<roles::ProgramOptionalCommand>>::Output {
		<Self as RoleSource<roles::ProgramOptionalCommand>>::role(self)
	}

	fn words(&self) -> <Self as RoleSource<roles::ProgramWords>>::Output {
		<Self as RoleSource<roles::ProgramWords>>::role(self)
	}

	fn operator(&self) -> <Self as RoleSource<roles::ProgramOperator>>::Output {
		<Self as RoleSource<roles::ProgramOperator>>::role(self)
	}
}

impl<Source> ProgramCardinalityRoles for Source where
	Source: RoleSource<roles::ProgramOptionalCommand>
		+ RoleSource<roles::ProgramWords>
		+ RoleSource<roles::ProgramOperator>
{
}

trait ProgramSingularWordsRole: RoleSource<roles::ProgramSingularWords> {
	fn singular_words(&self) -> <Self as RoleSource<roles::ProgramSingularWords>>::Output {
		<Self as RoleSource<roles::ProgramSingularWords>>::role(self)
	}
}

impl<Source> ProgramSingularWordsRole for Source where
	Source: RoleSource<roles::ProgramSingularWords>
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

fn program() -> Lowering {
	lowering("program", |program: Input<ast::Program>| {
		named("commands", program.commands().lower_with(command()))
	})
}

fn command() -> Lowering {
	lowering("command", |_command: Input<ast::Command>| {
		category((let_command(), application()))
			.otherwise(unknown_command())
			.recover_with(unknown_command())
	})
}

fn unknown_command() -> Lowering {
	lowering("unknown-command", |_command: Input<ast::Command>| unit())
}

fn let_command() -> Lowering {
	lowering("let-command", |command: Input<ast::LetCommand>| {
		named("name", command.name().lower_with(name()))
			.named("values", command.values().lower_with(expression()))
			.propagate_failure()
	})
}

fn application() -> Lowering {
	lowering("application", |application: Input<ast::Application>| {
		named("callee", application.callee().lower_with(expression()))
			.named(
				"arguments",
				application.arguments().lower_with(expression()),
			)
			.propagate_failure()
	})
}

fn expression() -> Lowering {
	lowering("expression", |_expression: Input<ast::Expression>| {
		category((name(), application()))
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

fn name() -> Lowering {
	lowering("name", |name: Input<ast::Word>| syntax(name))
}

fn unused() -> Lowering {
	lowering("unused", |unused: Input<ast::Unused>| syntax(unused))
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
			"unknown-command",
			"name",
			"expression",
			"unknown-expression",
		]
	);

	let (_, program) = hir.target("program").unwrap();
	let TargetDefinition::Product(product) = &program.definition else {
		panic!("program should be a product");
	};
	let fields = &product.fields;
	assert_eq!(fields.len(), 1);
	assert_eq!(fields[0].name, "commands");
	assert_eq!(fields[0].cardinality, Cardinality::Many);
	assert!(matches!(
		&fields[0].value,
		FieldValue::Target { role, target, .. }
			if role == "commands" && hir.targets()[target.0].name == "command"
	));

	let (_, command) = hir.target("command").unwrap();
	let TargetDefinition::Category(category) = &command.definition else {
		panic!("command should be a category");
	};
	assert_eq!(
		category
			.members
			.iter()
			.map(|member| hir.targets()[member.0].name.as_str())
			.collect::<Vec<_>>(),
		["let-command", "application"]
	);
	assert!(matches!(
		category.no_match,
		NoMatchPolicy::Otherwise(target)
			if hir.targets()[target.0].name == "unknown-command"
	));
	assert!(matches!(
		category.failure,
		FailurePolicy::RecoverWith(target)
			if hir.targets()[target.0].name == "unknown-command"
	));

	let (_, application) = hir.target("application").unwrap();
	let TargetDefinition::Product(product) = &application.definition else {
		panic!("application should be a product");
	};
	let fields = &product.fields;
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
			"  on NoMatch: otherwise unknown-command\n",
			"  on Failed: recover with unknown-command\n",
			"target let-command <- fixture::let-command\n",
			"  name: one name <- name\n",
			"  values: many expression <- values\n",
			"  on Failed: propagate\n",
			"target application <- fixture::application\n",
			"  callee: one expression <- callee\n",
			"  arguments: many expression <- arguments\n",
			"  on Failed: propagate\n",
			"target unknown-command <- fixture::command\n",
			"  unit\n",
			"target name <- fixture::word\n",
			"  syntax\n",
			"target expression <- fixture::expression\n",
			"  category: name application\n",
			"  on NoMatch: otherwise unknown-expression\n",
			"  on Failed: recover with unknown-expression\n",
			"target unknown-expression <- fixture::expression\n",
			"  unit\n",
		)
	);
}

#[test]
fn reads_plan_configuration_without_putting_it_in_the_authoring_api() {
	struct Config {
		name: &'static str,
	}

	let hir = LoweringPlan::build(Config { name: "configured" }, |hir| {
		let configured = lowering("configured", |_word: Input<ast::Word>| unit());
		hir
			.name(with_config::<Config, _>(|config| config.name))
			.root(configured)
	})
	.unwrap();

	assert_eq!(hir.name(), "configured");
}

#[test]
fn preserves_optional_node_cardinality() {
	fn cardinalities() -> Lowering {
		lowering("cardinalities", |program: Input<ast::Program>| {
			named(
				"optional-command",
				program.optional_command().lower_with(command()),
			)
			.propagate_failure()
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(cardinalities())).unwrap();
	let (_, target) = hir.target("cardinalities").unwrap();
	let TargetDefinition::Product(product) = &target.definition else {
		panic!("cardinalities should be a product");
	};
	let fields = &product.fields;

	assert_eq!(fields.len(), 1);
	assert_eq!(fields[0].name, "optional-command");
	assert_eq!(fields[0].cardinality, Cardinality::Optional);

	let source = hir.generate().unwrap();
	syn::parse_file(&source).expect("cardinality fixture should generate valid Rust syntax");
	assert!(
		source.contains("optional_command: ::std::option::Option<Command>"),
		"{source}"
	);
	assert!(source.contains("pub fn optional_command(&self) -> ::std::option::Option<&Command>"));
}

#[test]
fn resolves_token_recognition_without_construction_captures() {
	fn recognized_words() -> Lowering {
		lowering("recognized-words", |program: Input<ast::Program>| {
			program
				.words()
				.match_sequence((exact("let").commit(), exact("name")), |()| unit())
		})
	}

	fn error_program() -> Lowering {
		lowering("error-program", |_program: Input<ast::Program>| unit())
	}

	fn root() -> Lowering {
		lowering("token-root", |_program: Input<ast::Program>| {
			category((recognized_words(),))
				.otherwise(error_program())
				.recover_with(error_program())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();
	let (_, recognized) = hir.target("recognized-words").unwrap();
	let recognition = recognized.recognition.as_ref().unwrap();
	assert_eq!(recognition.role, "words");
	assert_eq!(recognition.cardinality, Cardinality::Many);
	assert_eq!(recognition.item, SequenceItem::Token);
	assert!(matches!(
		&recognition.elements[..],
		[
			PatternElement::Exact {
				spelling,
				commit: true,
			},
			PatternElement::Exact {
				spelling: second,
				commit: false,
			}
		] if spelling == "let" && second == "name"
	));
	assert!(matches!(recognized.definition, TargetDefinition::Unit));
	assert_eq!(
		hir.outcomes(hir.target("recognized-words").unwrap().0),
		pulsars_hir_builder::OutcomeSummary {
			may_no_match: true,
			may_fail: true,
		}
	);

	let source = hir.generate().unwrap();
	assert!(source.contains("__pulsars_sequence[__pulsars_source_index] == \"let\""));
	assert!(source.contains("__pulsars_sequence[__pulsars_source_index] == \"name\""));
	assert!(!source.contains("__pulsars_capture_"));
	assert!(source.contains("DiagnosticKind::PatternMismatch"));
}

#[test]
fn propagates_the_failure_bound_by_a_fallible_recovery_call() {
	fn source_leaf() -> Lowering {
		lowering("source-leaf", |command: Input<ast::Command>| {
			syntax(command)
		})
	}

	fn source_recovery() -> Lowering {
		lowering("source-recovery", |command: Input<ast::Command>| {
			syntax(command)
		})
	}

	fn recovered() -> Lowering {
		lowering("recovered", |_command: Input<ast::Command>| {
			category((source_leaf(),)).recover_with(source_recovery())
		})
	}

	fn total_recovery() -> Lowering {
		lowering("total-recovery", |_command: Input<ast::Command>| unit())
	}

	fn root() -> Lowering {
		lowering("recovery-root", |_command: Input<ast::Command>| {
			category((recovered(),)).recover_with(total_recovery())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();
	let source = hir.generate().unwrap();

	syn::parse_file(&source).expect("fallible recovery should generate valid Rust syntax");
	assert!(!source.contains("recovery_failure"), "{source}");
	assert!(
		source.matches("Err(failure)").count() >= 2,
		"the recovery match should bind and propagate the same failure: {source}"
	);
}

#[test]
fn same_type_capture_many_has_no_impossible_cast_failure() {
	fn command_leaf() -> Lowering {
		lowering("command-leaf", |_command: Input<ast::Command>| unit())
	}

	fn recognized_commands() -> Lowering {
		lowering("recognized-commands", |program: Input<ast::Program>| {
			program.commands().match_sequence(
				(exact("import").commit(), capture_many::<ast::Command>()),
				|(commands,)| named("commands", commands.lower_with(command_leaf())),
			)
		})
	}

	fn error_program() -> Lowering {
		lowering("capture-error-program", |_program: Input<ast::Program>| {
			unit()
		})
	}

	fn root() -> Lowering {
		lowering("capture-root", |_program: Input<ast::Program>| {
			category((recognized_commands(),)).otherwise(error_program())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();
	let recognized = hir.target("recognized-commands").unwrap().0;
	assert_eq!(
		hir.outcomes(recognized),
		pulsars_hir_builder::OutcomeSummary {
			may_no_match: true,
			may_fail: false,
		}
	);

	let source = hir.generate().unwrap();
	syn::parse_file(&source).expect("same-type repeated capture should generate valid Rust syntax");
	assert!(
		source.contains("__pulsars_sequence[__pulsars_source_index].clone()"),
		"{source}"
	);
	assert!(
		!source.contains("<syntax::Command as ::pulsars_syntax::AstNode>::cast"),
		"same-type captures should not recast typed syntax values: {source}"
	);
}

#[test]
fn resolves_singular_token_recognition_without_sequence_projection() {
	fn recognized_operator() -> Lowering {
		lowering("recognized-operator", |program: Input<ast::Program>| {
			program.operator().recognize(exact("+"), unit)
		})
	}

	fn error_program() -> Lowering {
		lowering("error-program", |_program: Input<ast::Program>| unit())
	}

	fn root() -> Lowering {
		lowering("singular-root", |_program: Input<ast::Program>| {
			category((recognized_operator(),))
				.otherwise(error_program())
				.recover_with(error_program())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();
	let (_, recognized) = hir.target("recognized-operator").unwrap();
	let recognition = recognized.recognition.as_ref().unwrap();
	assert_eq!(recognition.role, "operator");
	assert_eq!(recognition.cardinality, Cardinality::One);
	assert_eq!(recognition.item, SequenceItem::Token);
	assert!(matches!(
		&recognition.elements[..],
		[PatternElement::Exact {
			spelling,
			commit: false,
		}] if spelling == "+"
	));
	assert_eq!(
		hir.outcomes(hir.target("recognized-operator").unwrap().0),
		pulsars_hir_builder::OutcomeSummary {
			may_no_match: true,
			may_fail: false,
		}
	);

	let source = hir.generate().unwrap();
	assert!(source.contains("Option::Some(__pulsars_token)"), "{source}");
	assert!(source.contains("__pulsars_token != \"+\""), "{source}");
	assert!(!source.contains("collect::<::std::vec::Vec<_>>()"));
	assert!(!source.contains("__pulsars_sequence"));
	assert!(!source.contains("dynamic target"));
}

#[test]
fn recognition_source_cardinality_changes_the_schema_fingerprint() {
	fn repeated_recognition() -> Lowering {
		lowering("recognized", |program: Input<ast::Program>| {
			program
				.words()
				.match_sequence((exact("word"),), |()| unit())
		})
	}

	fn singular_recognition() -> Lowering {
		lowering("recognized", |program: Input<ast::Program>| {
			program.singular_words().recognize(exact("word"), unit)
		})
	}

	fn error_program() -> Lowering {
		lowering("error-program", |_program: Input<ast::Program>| unit())
	}

	fn repeated_root() -> Lowering {
		lowering("root", |_program: Input<ast::Program>| {
			category((repeated_recognition(),))
				.otherwise(error_program())
				.recover_with(error_program())
		})
	}

	fn singular_root() -> Lowering {
		lowering("root", |_program: Input<ast::Program>| {
			category((singular_recognition(),))
				.otherwise(error_program())
				.recover_with(error_program())
		})
	}

	let repeated = LoweringPlan::build((), |hir| hir.name("fixture").root(repeated_root())).unwrap();
	let singular = LoweringPlan::build((), |hir| hir.name("fixture").root(singular_root())).unwrap();

	assert_ne!(repeated.schema_fingerprint(), singular.schema_fingerprint());
}

#[test]
fn rejects_a_non_terminal_many_capture() {
	fn invalid() -> Lowering {
		lowering("invalid-pattern", |program: Input<ast::Program>| {
			program.commands().match_sequence(
				(capture_many::<ast::Command>(), exact("tail")),
				|(commands,)| named("commands", commands.lower_with(command())),
			)
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(invalid())).unwrap_err(),
		HirError::NonTerminalManyCapture {
			target: "invalid-pattern".into(),
			pattern_index: 0,
		}
	);
}

#[test]
fn unit_is_a_total_zero_field_product() {
	fn noop() -> Lowering {
		lowering("noop", |_word: Input<ast::Word>| unit())
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(noop())).unwrap();
	assert!(matches!(
		hir.target("noop").unwrap().1.definition,
		TargetDefinition::Unit
	));
	assert!(hir.root_outcomes().is_total());

	let source = hir.generate().unwrap();
	assert!(source.contains("pub struct Noop;"));
	assert!(source.contains("pub const fn new() -> Self"));
}

#[test]
fn requires_explicit_failure_propagation_from_a_fallible_product() {
	fn fallible() -> Lowering {
		lowering("fallible", |command: Input<ast::LetCommand>| {
			named("name", command.name().lower_with(name()))
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(fallible())).unwrap_err(),
		HirError::MissingOutcomePolicy {
			target: "fallible".into(),
			outcome: Outcome::Failed,
		}
	);
}

#[test]
fn rejects_an_outcome_that_can_escape_the_public_root() {
	fn leaf() -> Lowering {
		lowering("leaf", |_command: Input<ast::LetCommand>| unit())
	}

	fn root() -> Lowering {
		lowering("root", |_command: Input<ast::Command>| {
			category((leaf(),)).propagate_no_match()
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap_err(),
		HirError::NonTotalRoot {
			target: "root".into(),
			may_no_match: true,
			may_fail: false,
		}
	);
}

#[test]
fn a_total_same_input_member_proves_category_no_match_cannot_escape() {
	fn leaf() -> Lowering {
		lowering("same-input-leaf", |_command: Input<ast::Command>| unit())
	}

	fn root() -> Lowering {
		lowering("same-input-root", |_command: Input<ast::Command>| {
			category((leaf(),))
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();
	assert!(hir.root_outcomes().is_total());
	let TargetDefinition::Category(category) = &hir.target("same-input-root").unwrap().1.definition
	else {
		panic!("root should be a category");
	};
	assert_eq!(category.no_match, NoMatchPolicy::Unspecified);
}

#[test]
fn validates_category_policy_declarations_and_inputs() {
	fn leaf() -> Lowering {
		lowering("leaf", |_command: Input<ast::LetCommand>| unit())
	}

	fn missing() -> Lowering {
		lowering("missing", |_command: Input<ast::Command>| {
			category((leaf(),))
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(missing())).unwrap_err(),
		HirError::MissingOutcomePolicy {
			target: "missing".into(),
			outcome: Outcome::NoMatch,
		}
	);

	fn fallible() -> Lowering {
		lowering("fallible-member", |command: Input<ast::Command>| {
			syntax(command)
		})
	}

	fn missing_recovery() -> Lowering {
		lowering("missing-recovery", |_command: Input<ast::Command>| {
			category((fallible(),))
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(missing_recovery())).unwrap_err(),
		HirError::MissingOutcomePolicy {
			target: "missing-recovery".into(),
			outcome: Outcome::Failed,
		}
	);

	fn wrong_input() -> Lowering {
		lowering("wrong-input", |_word: Input<ast::Word>| unit())
	}

	fn incompatible() -> Lowering {
		lowering("incompatible", |_command: Input<ast::Command>| {
			category((leaf(),)).otherwise(wrong_input())
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(incompatible())).unwrap_err(),
		HirError::IncompatiblePolicyInput {
			target: "incompatible".into(),
			outcome: Outcome::NoMatch,
			policy_target: "wrong-input".into(),
			expected: ast::Command::AST_TYPE,
			actual: ast::Word::AST_TYPE,
		}
	);

	fn duplicate() -> Lowering {
		lowering("duplicate-policy", |_command: Input<ast::Command>| {
			category((leaf(),)).propagate_no_match().otherwise(leaf())
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(duplicate())).unwrap_err(),
		HirError::DuplicateOutcomePolicy {
			target: "duplicate-policy".into(),
			outcome: Outcome::NoMatch,
		}
	);
}

#[test]
fn rejects_policy_cycles_that_do_not_consume_syntax() {
	fn leaf() -> Lowering {
		lowering("cycle-leaf", |_command: Input<ast::Command>| unit())
	}

	fn first() -> Lowering {
		lowering("first", |_command: Input<ast::Command>| {
			category((leaf(),)).otherwise(second())
		})
	}

	fn second() -> Lowering {
		lowering("second", |_command: Input<ast::Command>| {
			category((leaf(),)).otherwise(first())
		})
	}

	assert_eq!(
		LoweringPlan::build((), |hir| hir.name("fixture").root(first())).unwrap_err(),
		HirError::CyclicOutcomePolicies {
			targets: vec!["first".into(), "second".into()],
		}
	);
}

#[test]
fn rejects_duplicate_product_fields() {
	fn duplicate() -> Lowering {
		lowering("duplicate", |command: Input<ast::LetCommand>| {
			named("name", command.name().lower_with(name()))
				.named("name", command.name().lower_with(name()))
		})
	}

	let error = LoweringPlan::build((), |hir| hir.name("fixture").root(duplicate())).unwrap_err();

	assert_eq!(
		error,
		HirError::DuplicateField {
			target: "duplicate".into(),
			field: "name".into(),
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
		lowering("shared", |_program: Input<ast::Program>| unit())
	}

	fn conflicting() -> Lowering {
		lowering("shared", |_command: Input<ast::Command>| unit())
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
fn _token_selection_shape(input: &Input<ast::Program>) -> Tokens<Many> {
	input.words()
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
	assert_eq!(source.matches("pub const fn from_id(").count(), 2);
	assert!(source.contains("pub struct Vocabulary"));
	assert!(source.contains("impl ::pulsars_hir::DiagnosticVocabulary for Vocabulary"));
	assert!(source.contains("fn __pulsars_lower_program("));
	assert!(source.contains("fn __pulsars_lower_application("));
	assert!(source.contains("::pulsars_syntax::RoleSource<"));
	assert!(source.contains("pub fn lower("));
	assert!(!source.contains("HashMap"));
	assert!(!source.contains("dynamic target"));
	assert!(!source.contains("interpreter"));
}

#[test]
fn article_metadata_is_inferred_but_does_not_change_schema_identity() {
	fn automatic() -> Lowering {
		lowering("expression", |_input: Input<ast::Program>| unit())
	}
	fn overridden() -> Lowering {
		lowering("expression", |_input: Input<ast::Program>| unit()).article(Article::A)
	}

	let automatic = LoweringPlan::build((), |hir| hir.name("fixture").root(automatic())).unwrap();
	let overridden = LoweringPlan::build((), |hir| hir.name("fixture").root(overridden())).unwrap();

	assert_eq!(
		automatic.schema_fingerprint(),
		overridden.schema_fingerprint()
	);
	assert!(automatic
		.generate()
		.unwrap()
		.contains("::pulsars_hir::Article::An"));
	assert!(overridden
		.generate()
		.unwrap()
		.contains("::pulsars_hir::Article::A"));
}

#[test]
fn recursive_handles_reject_conflicting_explicit_articles() {
	fn expression() -> Lowering {
		lowering("expression", |_input: Input<ast::Program>| unit()).article(Article::A)
	}

	let error = LoweringPlan::build((), |hir| {
		let root = expression();
		let _ = expression().article(Article::An);
		hir.name("fixture").root(root)
	})
	.unwrap_err();

	assert!(matches!(error, HirError::ConflictingArticle { .. }));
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
fn generates_multiple_category_roots_in_one_recursive_family() {
	fn error_program() -> Lowering {
		lowering("recursive-error", |_program: Input<ast::Program>| unit())
	}

	fn first_category() -> Lowering {
		lowering("first-category", |_program: Input<ast::Program>| {
			category((first_product(),)).recover_with(error_program())
		})
	}

	fn first_product() -> Lowering {
		lowering("first-product", |program: Input<ast::Program>| {
			named("second", program.recursive().lower_with(second_category())).propagate_failure()
		})
	}

	fn second_category() -> Lowering {
		lowering("second-category", |_program: Input<ast::Program>| {
			category((second_product(),)).recover_with(error_program())
		})
	}

	fn second_product() -> Lowering {
		lowering("second-product", |program: Input<ast::Program>| {
			named("first", program.recursive().lower_with(first_category())).propagate_failure()
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(first_category())).unwrap();
	let source = hir.generate().unwrap();

	syn::parse_file(&source).expect("multiple recursive category roots should generate valid Rust");
	assert!(source.contains("pub struct FirstCategory(::std::sync::Arc<FirstCategoryVariant>);"));
	assert!(source.contains("pub struct SecondCategory(::std::sync::Arc<SecondCategoryVariant>);"));
	assert!(source.contains("second: SecondCategory"));
	assert!(source.contains("first: FirstCategory"));
}

#[test]
fn rejects_a_recursive_family_without_a_category_root() {
	fn recursive_product() -> Lowering {
		lowering("recursive-product", |program: Input<ast::Program>| {
			named(
				"recursive",
				program.recursive().lower_with(recursive_product()),
			)
			.propagate_failure()
		})
	}

	fn error_program() -> Lowering {
		lowering("error-program", |_program: Input<ast::Program>| unit())
	}

	fn root() -> Lowering {
		lowering("root", |_program: Input<ast::Program>| {
			category((recursive_product(),))
				.otherwise(error_program())
				.recover_with(error_program())
		})
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(root())).unwrap();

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
		lowering("123", |_word: Input<ast::Word>| unit())
	}

	fn error_word() -> Lowering {
		lowering("error-word", |_word: Input<ast::Word>| unit())
	}

	fn root_with_invalid_target() -> Lowering {
		lowering("root", |_word: Input<ast::Word>| {
			category((invalid_target(),))
				.otherwise(error_word())
				.recover_with(error_word())
		})
	}

	let hir = LoweringPlan::build((), |hir| {
		hir.name("fixture").root(root_with_invalid_target())
	})
	.unwrap();
	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::InvalidRustIdentifier { name: "123".into() }
	);

	fn invalid_field() -> Lowering {
		lowering("valid", |command: Input<ast::LetCommand>| {
			named("!!!", command.name().lower_with(name())).propagate_failure()
		})
	}

	fn error_let() -> Lowering {
		lowering("error-let", |_command: Input<ast::LetCommand>| unit())
	}

	fn root_with_invalid_field() -> Lowering {
		lowering("root", |_command: Input<ast::LetCommand>| {
			category((invalid_field(),))
				.otherwise(error_let())
				.recover_with(error_let())
		})
	}

	let hir = LoweringPlan::build((), |hir| {
		hir.name("fixture").root(root_with_invalid_field())
	})
	.unwrap();
	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::InvalidRustIdentifier {
			name: "valid.!!!".into(),
		}
	);
}

#[test]
fn reserves_the_generated_vocabulary_type_name() {
	fn vocabulary() -> Lowering {
		lowering("vocabulary", |_word: Input<ast::Word>| unit())
	}

	let hir = LoweringPlan::build((), |hir| hir.name("fixture").root(vocabulary())).unwrap();
	assert_eq!(
		hir.generate().unwrap_err(),
		HirGenerateError::RustIdentifierConflict {
			first: "generated diagnostic vocabulary".into(),
			second: "vocabulary".into(),
			identifier: "Vocabulary".into(),
		}
	);
}
