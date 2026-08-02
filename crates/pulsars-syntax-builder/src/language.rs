use std::collections::HashSet;

use bon::bon;

// The `bon`-generated builder keeps its typestate module private; re-export the
// completeness bound so `Grammar::build` can accept "a configured builder".
pub use language_builder::IsComplete;

use crate::{
	compile::{compile, compile_forking},
	expression::OperatorPosition,
	Expression, LanguageError, ParseTable, Rule, Terminal, TriviaPolicy,
};

/// A validated grammar: a start rule plus every terminal and non-terminal
/// reachable from it.  Construct one with [`Language::builder`], then turn it
/// into an LL(1) table with [`Language::compile`].
pub struct Language {
	name: String,
	/// Reachable terminals, deduplicated by pattern, in discovery order.
	terminals: Vec<Terminal>,
	/// Reachable rules; `rules[0]` is the root / start symbol.
	rules: Vec<Rule>,
	trivia_policy: TriviaPolicy,
	/// The named roles per rule, computed once at construction with each `Many`
	/// role's collection-mutator base already resolved into `Role.singular`. Cached
	/// so validation and codegen read identical data and never re-run inflection
	/// (whose global rules are mutable) after the grammar is validated.
	pub(crate) roles: Vec<(String, Vec<crate::Role>)>,
}

#[bon]
impl Language {
	#[builder]
	pub fn new(
		#[builder(into)] name: String,
		root: Rule,
		#[builder(default)] trivia_policy: TriviaPolicy,
		/// Trivia terminals (whitespace / comments). They never appear in a
		/// production, so they are declared here rather than discovered.
		#[builder(default)]
		trivia: Vec<Terminal>,
	) -> Result<Self, LanguageError> {
		let (mut terminals, rules, undefined) = collect(root);

		if !undefined.is_empty() {
			return Err(LanguageError::UndefinedRules(undefined));
		}
		crate::roles::validate_categories(&rules)?;
		if let Some(rule) = rules
			.iter()
			.find(|rule| crate::codegen::pascal_case(rule.name()) == "SyntaxRole")
		{
			return Err(LanguageError::ReservedAstTypeName {
				rule: rule.name().to_owned(),
				identifier: "SyntaxRole".to_owned(),
			});
		}

		// Append trivia terminals after the production terminals (deduped by
		// pattern), so they get table columns without being parser inputs.
		for terminal in trivia {
			if !terminals.iter().any(|t| t.value() == terminal.value()) {
				terminals.push(terminal);
			}
		}

		// Order exact-literal terminals before regex terminals (stable). Terminal
		// ids drive the per-mode DFA pattern order, and the lexer breaks an
		// equal-length match in favour of the lowest pattern id — so a keyword
		// (exact) beats an identifier (regex) of the same length, while longest-match
		// still lets a longer identifier win. Without this, `function` and the
		// identifier `function` are indistinguishable on a tie.
		terminals.sort_by_key(|t| !t.is_exact());

		// Compute the roles once and resolve every `Many` role's collection-mutator base
		// into `Role.singular`, so codegen never re-derives it (inflection rules are a
		// mutable global). Then validate: role names must resolve to distinct mutator
		// names within a rule, or the AST would emit duplicate `push_*`/`insert_*` methods.
		let roles = crate::roles::resolve_roles(&rules);
		crate::roles::check_role_name_collisions(&roles)?;
		let categories = crate::roles::compute_categories(&rules);
		crate::roles::check_role_selector_overlaps(&roles, &categories)?;

		Ok(Self {
			name,
			terminals,
			rules,
			trivia_policy,
			roles,
		})
	}

	pub fn name(&self) -> &str {
		&self.name
	}

	pub(crate) fn terminals(&self) -> &[Terminal] {
		&self.terminals
	}

	pub(crate) fn rules(&self) -> &[Rule] {
		&self.rules
	}

	/// Compile this grammar into an LL(1) [`ParseTable`].
	///
	/// Computes FIRST/FOLLOW sets and fills the table, returning
	/// [`LanguageError::NotLl1`] if the grammar has parse-table conflicts.
	pub fn compile(&self) -> Result<ParseTable, LanguageError> {
		compile(&self.terminals, &self.rules, self.trivia_policy)
	}

	/// Compile into a [`ParseTable`] that **retains** LL(1) conflicts as
	/// multi-production cells (for the forking parser) rather than rejecting them.
	/// Undefined rules and lexical ambiguity are still errors.
	pub fn compile_forking(&self) -> Result<ParseTable, LanguageError> {
		compile_forking(&self.terminals, &self.rules, self.trivia_policy)
	}

	/// Whether the grammar is LL(1) — i.e. one token of lookahead always picks a single
	/// production, so the parser never forks.
	///
	/// [`generate`](Self::generate) does not require this: it compiles conflicts rather
	/// than rejecting them, and emits an identical table either way when there are none.
	/// This is the deliberate assertion for a grammar that is *meant* to stay
	/// deterministic — put it in a test and an accidental ambiguity fails loudly instead
	/// of silently costing forks at parse time. To enforce it at generation time
	/// instead, build with [`generate_strict`](Self::generate_strict).
	///
	/// `false` for a grammar with an LL(1) conflict, and also for one that does not
	/// compile at all; [`compile`](Self::compile) reports which.
	pub fn is_ll1(&self) -> bool {
		self.compile().is_ok()
	}
}

/// Walk the grammar from `root`, collecting reachable terminals (deduped by
/// pattern) and rules (deduped by identity, root first), and recording the
/// names of any rule that was referenced but never given a body.
fn collect(root: Rule) -> (Vec<Terminal>, Vec<Rule>, Vec<String>) {
	let mut terminals: Vec<Terminal> = Vec::new();
	let mut terminal_seen: HashSet<String> = HashSet::new();
	let mut rules: Vec<Rule> = Vec::new();
	let mut rule_seen: HashSet<usize> = HashSet::new();
	let mut undefined: Vec<String> = Vec::new();
	// Rules that are *defined by* a Pratt operator (the produced node kinds, e.g.
	// `binary`, declared with `node`). They have no body, but are not undefined — the Pratt loop
	// builds them.
	let mut pratt_nodes: HashSet<usize> = HashSet::new();

	rule_seen.insert(root.key());
	rules.push(root);

	let mut next = 0;
	while next < rules.len() {
		let rule = rules[next].clone();
		next += 1;

		match &*rule.expression() {
			None if pratt_nodes.contains(&rule.key()) => {}
			None => undefined.push(rule.name().to_owned()),
			Some(expr) => collect_expr(
				expr,
				&mut terminals,
				&mut terminal_seen,
				&mut rules,
				&mut rule_seen,
				&mut pratt_nodes,
			),
		}

		// Recovery anchors may name terminals that never appear in a production;
		// they still need a parse-table column.
		for terminal in rule.recovery().iter() {
			if terminal_seen.insert(terminal.value().to_owned()) {
				terminals.push(terminal.clone());
			}
		}
	}

	(terminals, rules, undefined)
}

/// The tail terminals a Pratt operator's position carries (beyond its trigger): a
/// ternary's separator, a call's separator + closer, an index's closer, a member's
/// name. They must be collected as reachable so they get parse-table columns.
fn operator_position_terminals(operator_position: &OperatorPosition) -> Vec<&Terminal> {
	match operator_position {
		OperatorPosition::Prefix { .. }
		| OperatorPosition::Infix { .. }
		| OperatorPosition::Postfix { .. } => Vec::new(),
		OperatorPosition::Ternary { separator, .. } => vec![separator],
		OperatorPosition::Index { close, .. } => vec![close],
		OperatorPosition::OptionalIndex { close, .. } => vec![close],
		OperatorPosition::Call {
			separator, close, ..
		} => vec![separator, close],
		OperatorPosition::Member { name, .. } => vec![name],
		OperatorPosition::InfixSeq { tail, .. } => tail.iter().collect(),
		// A cast's tail is a rule, not a terminal — collected via `operator_position_rules`.
		OperatorPosition::TailRule { .. } => Vec::new(),
	}
}

/// The tail *rules* a Pratt operator's position references (a cast's `type` rule, a ternary's
/// middle-operand rule). They must be collected as reachable so they get rule ids and
/// productions.
fn operator_position_rules(operator_position: &OperatorPosition) -> Vec<&Rule> {
	match operator_position {
		OperatorPosition::TailRule { rule, .. } => vec![rule],
		OperatorPosition::Ternary { mid, .. } => vec![mid],
		_ => Vec::new(),
	}
}

fn collect_expr(
	expr: &Expression,
	terminals: &mut Vec<Terminal>,
	terminal_seen: &mut HashSet<String>,
	rules: &mut Vec<Rule>,
	rule_seen: &mut HashSet<usize>,
	pratt_nodes: &mut HashSet<usize>,
) {
	match expr {
		Expression::Terminal(t) | Expression::NameSlot(t) => {
			if terminal_seen.insert(t.value().to_owned()) {
				terminals.push(t.clone());
			}
		}
		Expression::Rule(r) => {
			if rule_seen.insert(r.key()) {
				rules.push(r.clone());
			}
		}
		Expression::Named(_, _, inner) | Expression::Repeat(inner) => collect_expr(
			inner,
			terminals,
			terminal_seen,
			rules,
			rule_seen,
			pratt_nodes,
		),
		Expression::Optional { inner, .. } => collect_expr(
			inner,
			terminals,
			terminal_seen,
			rules,
			rule_seen,
			pratt_nodes,
		),
		Expression::Alternate(items) | Expression::Sequence(items) | Expression::Category(items) => {
			for item in items {
				collect_expr(
					item,
					terminals,
					terminal_seen,
					rules,
					rule_seen,
					pratt_nodes,
				);
			}
		}
		Expression::Pratt(p) => {
			collect_expr(
				&p.atom,
				terminals,
				terminal_seen,
				rules,
				rule_seen,
				pratt_nodes,
			);
			for op in &p.operators {
				// The trigger terminal, plus any tail terminals living in the position
				// (a ternary's `:`, a call's `,`/`)`, an index's `]`, a member's name).
				for terminal in
					std::iter::once(&op.terminal).chain(operator_position_terminals(&op.operator_position))
				{
					if terminal_seen.insert(terminal.value().to_owned()) {
						terminals.push(terminal.clone());
					}
				}
				// The node rule is *defined* by being a Pratt operator's product; record
				// it so the undefined-rule check accepts its empty body.
				if rule_seen.insert(op.node.key()) {
					rules.push(op.node.clone());
				}
				pratt_nodes.insert(op.node.key());
				// A cast operator's tail rule (the `type`) is referenced only here; add it
				// to the worklist so it (and its body) becomes reachable.
				for tail in operator_position_rules(&op.operator_position) {
					if rule_seen.insert(tail.key()) {
						rules.push(tail.clone());
					}
				}
			}
		}
	}
}
