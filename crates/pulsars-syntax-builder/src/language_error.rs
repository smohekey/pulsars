use thiserror::Error;

/// Error returned while building or compiling a [`Language`](crate::Language).
#[derive(Debug, Error)]
pub enum LanguageError {
	/// One or more reachable rules were referenced but never given a body.
	#[error("grammar has undefined rules: {}", .0.join(", "))]
	UndefinedRules(Vec<String>),

	/// The grammar is not LL(1): two different productions claim the same
	/// (rule, terminal) cell of the parse table.
	#[error("grammar is not LL(1): {}", format_conflicts(.0))]
	NotLl1(Vec<Conflict>),

	/// A terminal's regex pattern could not be compiled into the lexer DFA
	/// (during codegen).
	#[error("invalid lexer pattern: {0}")]
	InvalidPattern(String),

	/// One or more rules are lexically ambiguous: the terminals they can begin
	/// with share no single lexer mode. The inner `Vec` lists the rule names.
	#[error("rules are lexically ambiguous (no shared lexer mode): {}", .0.join(", "))]
	LexicalAmbiguity(Vec<String>),

	/// A rule was pinned (via `Rule::in_mode`) to a lexer mode no terminal declares
	/// (with `Terminal::in_modes`), so the mode has no lexer. The inner `Vec` describes
	/// each offending pin.
	#[error("unknown lexer mode(s): {}", .0.join("; "))]
	UnknownMode(Vec<String>),

	/// A terminal a rule needs is not available in a lexer mode that rule's body runs
	/// in — an inherited or pinned rule reaches a mode where one of its tokens cannot be
	/// lexed. Add the terminal to that mode with `Terminal::in_modes`, or pin the rule.
	/// The inner `Vec` lists each (terminal, rule, mode) mismatch.
	#[error("lexer-mode mismatch: {}", .0.join("; "))]
	ModeMismatch(Vec<String>),

	/// Two or more roles in the same rule generate the same AST method name — most
	/// often because a `Many` role's singularized mutator (`item` and `items` both
	/// yield `push_item`) clashes with another role's mutator or accessor. That
	/// would emit duplicate methods in the generated AST. Rename one of the roles.
	#[error("colliding AST method names: {}", format_role_collisions(.0))]
	RoleNameCollision(Vec<RoleCollision>),

	/// A rule or category normalizes to a Rust type name owned by generated AST support.
	#[error("rule `{rule}` generates the reserved AST type name `{identifier}`")]
	ReservedAstTypeName {
		/// Language-defined rule or category name.
		rule: String,
		/// Conflicting generator-owned Rust identifier.
		identifier: String,
	},

	/// Two differently typed roles in one rule can select the same generated AST
	/// node or token. Type-filtered accessors cannot distinguish which authored
	/// role owns that value, so generation would silently return the wrong child.
	#[error("overlapping AST role selectors: {}", format_role_selector_overlaps(.0))]
	RoleSelectorOverlap(Vec<RoleSelectorOverlap>),

	/// One or more members of a transparent category cannot contribute a generated
	/// AST variant. Category members must be non-terminal rules, optionally preceded
	/// by zero-width assertion guards.
	#[error("invalid category members: {}", format_category_member_errors(.0))]
	InvalidCategoryMembers(Vec<CategoryMemberError>),

	/// A `category(...)` expression was nested inside another expression rather than
	/// standing alone as a rule body. Only a complete rule can own the transparent
	/// typed sum generated for a category.
	#[error("`category(...)` must be a rule body, not nested in another expression (rule `{0}`)")]
	NestedCategory(String),

	/// A `pratt(...)` expression was nested inside another expression (e.g.
	/// `seq(pratt(...))`, `opt(pratt(...))`) rather than standing alone as a rule body.
	/// A Pratt rule compiles to a precedence-climbing spec at the rule level and has no
	/// normalized productions, so it cannot be embedded. The inner `String` is the rule
	/// whose body nests it.
	#[error("`pratt(...)` must be a rule body, not nested in another expression (rule `{0}`)")]
	NestedPratt(String),

	/// One or more public Pratt operators declared a role set that cannot supply
	/// the semantic slots required by their operator form.
	#[error("invalid Pratt role layouts: {}", format_pratt_role_layout_errors(.0))]
	InvalidPrattRoleLayout(Vec<PrattRoleLayoutError>),
}

/// A malformed role layout on one Pratt operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrattRoleLayoutError {
	/// Pratt product node the malformed operator would produce.
	pub node: String,
	/// Trigger terminal naming the operator.
	pub operator: String,
	/// Stable name of the operator form, such as `prefix` or `call`.
	pub form: String,
	/// Semantic role slots required by that form, in runtime order.
	pub expected: Vec<String>,
	/// Authored role names and semantic slots.
	pub actual: Vec<String>,
}

/// One category member that cannot become a generated AST variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryMemberError {
	/// Grammar rule whose body defines the category.
	pub category: String,
	/// Zero-based position in the authored `category(...)` alternatives.
	pub member_index: usize,
	/// Unsupported expression at that position.
	pub shape: CategoryMemberShape,
}

/// Unsupported top-level expression shape used as a category member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryMemberShape {
	/// A directly authored lexer terminal.
	Terminal,
	/// A named role expression.
	Named,
	/// An optional expression.
	Optional,
	/// An ordinary alternation.
	Alternate,
	/// A sequence other than assertion guards followed by one rule.
	Sequence,
	/// A repeated expression.
	Repeat,
	/// A nested Pratt expression.
	Pratt,
	/// A nested category expression.
	Category,
	/// A contextual name slot.
	NameSlot,
}

impl CategoryMemberShape {
	fn description(self) -> &'static str {
		match self {
			Self::Terminal => "a terminal",
			Self::Named => "a named expression",
			Self::Optional => "an optional expression",
			Self::Alternate => "an alternate expression",
			Self::Sequence => "an unsupported sequence",
			Self::Repeat => "a repeated expression",
			Self::Pratt => "a Pratt expression",
			Self::Category => "a nested category expression",
			Self::NameSlot => "a name slot",
		}
	}
}

/// Roles in one rule that generate the same AST method name.
#[derive(Debug, Clone)]
pub struct RoleCollision {
	pub rule: String,
	/// The generated method name they collide on (e.g. `push_item`, `set_name`).
	pub method: String,
	pub roles: Vec<String>,
}

/// Differently typed roles in one rule whose generated selectors overlap.
#[derive(Debug, Clone)]
pub struct RoleSelectorOverlap {
	pub rule: String,
	pub first_role: String,
	pub first_target: String,
	pub second_role: String,
	pub second_target: String,
	/// Concrete syntax kinds or token kinds accepted by both selectors.
	pub shared_kinds: Vec<String>,
}

fn format_role_collisions(collisions: &[RoleCollision]) -> String {
	collisions
		.iter()
		.map(|c| {
			format!(
				"rule `{}` roles [{}] all generate `{}`",
				c.rule,
				c.roles.join(", "),
				c.method
			)
		})
		.collect::<Vec<_>>()
		.join("; ")
}

fn format_pratt_role_layout_errors(errors: &[PrattRoleLayoutError]) -> String {
	errors
		.iter()
		.map(|error| {
			format!(
				"{} operator `{}` producing `{}` expected [{}], found [{}]",
				error.form,
				error.operator,
				error.node,
				error.expected.join(", "),
				error.actual.join(", ")
			)
		})
		.collect::<Vec<_>>()
		.join("; ")
}

fn format_role_selector_overlaps(overlaps: &[RoleSelectorOverlap]) -> String {
	overlaps
		.iter()
		.map(|overlap| {
			format!(
				"rule `{}` roles `{}` ({}) and `{}` ({}) both select [{}]",
				overlap.rule,
				overlap.first_role,
				overlap.first_target,
				overlap.second_role,
				overlap.second_target,
				overlap.shared_kinds.join(", ")
			)
		})
		.collect::<Vec<_>>()
		.join("; ")
}

fn format_category_member_errors(errors: &[CategoryMemberError]) -> String {
	errors
		.iter()
		.map(|error| {
			format!(
				"category `{}` member {} is {}",
				error.category,
				error.member_index,
				error.shape.description()
			)
		})
		.collect::<Vec<_>>()
		.join("; ")
}

/// A single LL(1) parse-table conflict: rule `rule` has more than one
/// applicable production on lookahead terminal `terminal`.
#[derive(Debug, Clone)]
pub struct Conflict {
	pub rule: String,
	pub terminal: String,
}

fn format_conflicts(conflicts: &[Conflict]) -> String {
	conflicts
		.iter()
		.map(|c| format!("rule `{}` conflicts on `{}`", c.rule, c.terminal))
		.collect::<Vec<_>>()
		.join("; ")
}
