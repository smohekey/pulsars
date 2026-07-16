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

	/// Two or more `Many` roles in the same rule singularize to the same
	/// collection-mutator name (e.g. `item` and `items` both yield `push_item`),
	/// which would emit duplicate methods in the generated AST. Rename one of the
	/// roles so their singular forms differ.
	#[error("colliding collection-mutator names: {}", format_role_collisions(.0))]
	RoleNameCollision(Vec<RoleCollision>),
}

/// Roles in one rule whose singularized names collide into the same `push_`/
/// `insert_`/`remove_` mutator base.
#[derive(Debug, Clone)]
pub struct RoleCollision {
	pub rule: String,
	pub mutator: String,
	pub roles: Vec<String>,
}

fn format_role_collisions(collisions: &[RoleCollision]) -> String {
	collisions
		.iter()
		.map(|c| {
			format!(
				"rule `{}` roles [{}] all map to `push_{}`",
				c.rule,
				c.roles.join(", "),
				c.mutator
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
