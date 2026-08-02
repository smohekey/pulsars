use std::collections::HashSet;

use fxhash::FxHashMap;

use crate::{
	expression::{OperatorPosition, Pratt, PrattOperator, PrattRole, RoleSlot},
	roles::resolve_roles,
	terminal::DEFAULT_MODE,
	Cardinality, Conflict, Expression, Guard, LanguageError, LedForm, ParseTable, PrattAtom,
	PrattLed, PrattPrefix, PrattRoleLayoutError, PrattSpec, Predicate, Rule, Symbol, Terminal,
	TriviaPolicy,
};

/// Compile a validated set of terminals + rules into an LL(1) [`ParseTable`].
///
/// `rules` must be ordered with the start symbol at index 0 and contain every
/// non-terminal reachable from it, each with a bound expression (undefined
/// rules are rejected earlier, during language construction).  `terminals` is
/// every reachable terminal.  Both are deduplicated already.
pub(crate) fn compile(
	terminals: &[Terminal],
	rules: &[Rule],
	trivia_policy: TriviaPolicy,
) -> Result<ParseTable, LanguageError> {
	compile_inner(terminals, rules, trivia_policy, false)
}

/// Like [`compile`], but instead of rejecting LL(1) conflicts it **retains** them
/// as multi-production cells in the table, for the forking parser. (Undefined
/// rules and lexical ambiguity are still hard errors.)
pub(crate) fn compile_forking(
	terminals: &[Terminal],
	rules: &[Rule],
	trivia_policy: TriviaPolicy,
) -> Result<ParseTable, LanguageError> {
	compile_inner(terminals, rules, trivia_policy, true)
}

fn compile_inner(
	terminals: &[Terminal],
	rules: &[Rule],
	trivia_policy: TriviaPolicy,
	allow_conflicts: bool,
) -> Result<ParseTable, LanguageError> {
	let mut c = Compiler::new(terminals, rules, trivia_policy);

	// Normalize each original rule into flat productions — except a Pratt rule
	// (compiled to a `PrattSpec`, no productions, transparent) and the node rules a
	// Pratt operator produces (no body; the climbing loop builds them).
	for (i, rule) in rules.iter().enumerate() {
		match rule.expression().clone() {
			Some(Expression::Pratt(spec)) => {
				c.rule_transparent[i] = true;
				c.pratt_specs[i] = Some(c.build_pratt_spec(&spec)?);
			}
			// A category is a transparent alternation: real productions (so FIRST and
			// LL(1) dispatch work), but no wrapper node — the chosen member inlines.
			Some(expr @ Expression::Category(_)) => {
				c.rule_transparent[i] = true;
				let name = c.rule_names[i].clone();
				c.rule_prods[i] = c.normalize_body(&expr, &name)?;
			}
			Some(expr) => {
				let name = c.rule_names[i].clone();
				c.rule_prods[i] = c.normalize_body(&expr, &name)?;
			}
			// A Pratt operator's node rule (validated as defined in `language.rs`):
			// it produces a node but has no productions of its own.
			None => {}
		}
	}

	c.build(allow_conflicts)
}

/// How terminals map to lexer modes. Mode 0 is always the default mode; other
/// modes are numbered in first-seen order. Shared by [`compile`] (for
/// `lex_mode`) and codegen (for per-mode DFAs) so their indices agree.
pub(crate) struct ModeLayout {
	pub mode_count: usize,
	/// `mode_terminals[mode] = terminal ids in that mode` (ascending).
	pub mode_terminals: Vec<Vec<usize>>,
	/// `terminal_modes[terminal] = the mode indices it lives in`.
	pub terminal_modes: Vec<Vec<usize>>,
	/// `mode name → index`, so a rule's pinned mode name can be resolved to its index.
	pub mode_index: FxHashMap<String, usize>,
}

pub(crate) fn mode_layout(terminals: &[Terminal]) -> ModeLayout {
	let mut mode_index: FxHashMap<String, usize> = FxHashMap::default();
	mode_index.insert(DEFAULT_MODE.to_owned(), 0);
	for terminal in terminals {
		for mode in terminal.modes() {
			let next = mode_index.len();
			mode_index.entry(mode.clone()).or_insert(next);
		}
	}
	let mode_count = mode_index.len();

	let mut terminal_modes = Vec::with_capacity(terminals.len());
	let mut mode_terminals = vec![Vec::new(); mode_count];
	for (id, terminal) in terminals.iter().enumerate() {
		// Zero-width assertions match no bytes — they get a terminal id (a parser column)
		// but no lexer pattern, so they're excluded from every mode's DFA.
		if terminal.is_assertion() {
			terminal_modes.push(Vec::new());
			continue;
		}
		let modes: Vec<usize> = terminal.modes().iter().map(|m| mode_index[m]).collect();
		for &mode in &modes {
			mode_terminals[mode].push(id);
		}
		terminal_modes.push(modes);
	}

	ModeLayout {
		mode_count,
		mode_terminals,
		terminal_modes,
		mode_index,
	}
}

/// Lower a builder [`Guard`] (terminal references) into the runtime [`Predicate`] (terminal
/// ids), resolving each `TokenIn` set through `idx` into a sorted, deduplicated id set.
fn lower_guard(guard: &Guard, idx: &FxHashMap<String, usize>) -> Predicate {
	match guard {
		Guard::Break => Predicate::Break,
		Guard::Adjacent => Predicate::Adjacent,
		Guard::TokenIn { offset, set } => {
			let mut ids: Vec<usize> = set.iter().map(|t| idx[t.value()]).collect();
			ids.sort_unstable();
			ids.dedup();
			Predicate::TokenIn {
				offset: *offset,
				set: ids,
			}
		}
		Guard::Not(inner) => Predicate::Not(Box::new(lower_guard(inner, idx))),
		Guard::All(members) => Predicate::All(members.iter().map(|m| lower_guard(m, idx)).collect()),
		Guard::Any(members) => Predicate::Any(members.iter().map(|m| lower_guard(m, idx)).collect()),
	}
}

#[derive(Clone, Copy)]
enum ExpectedPrattSlot<'a> {
	Operand,
	Operands,
	OperatorToken,
	Token(&'a Terminal),
	Rule(&'a Rule),
}

impl ExpectedPrattSlot<'_> {
	fn matches(self, slot: &RoleSlot) -> bool {
		match (self, slot) {
			(Self::Operand, RoleSlot::Operand)
			| (Self::Operands, RoleSlot::Operands)
			| (Self::OperatorToken, RoleSlot::OperatorToken) => true,
			(Self::Token(expected), RoleSlot::Token(actual)) => expected.value() == actual.value(),
			(Self::Rule(expected), RoleSlot::Rule(actual)) => expected.key() == actual.key(),
			_ => false,
		}
	}

	fn label(self) -> String {
		match self {
			Self::Operand => "operand".to_owned(),
			Self::Operands => "operands".to_owned(),
			Self::OperatorToken => "operator-token".to_owned(),
			Self::Token(terminal) => format!("token `{}`", terminal.name()),
			Self::Rule(rule) => format!("rule `{}`", rule.name()),
		}
	}
}

fn role_slot_label(role: &PrattRole) -> String {
	let slot = match &role.slot {
		RoleSlot::Operand => "operand".to_owned(),
		RoleSlot::Operands => "operands".to_owned(),
		RoleSlot::OperatorToken => "operator-token".to_owned(),
		RoleSlot::Token(terminal) => format!("token `{}`", terminal.name()),
		RoleSlot::Rule(rule) => format!("rule `{}`", rule.name()),
	};
	format!("`{}`: {slot}", role.name)
}

fn expected_pratt_slots(position: &OperatorPosition) -> (&'static str, Vec<ExpectedPrattSlot<'_>>) {
	match position {
		OperatorPosition::Prefix { .. } => (
			"prefix",
			vec![ExpectedPrattSlot::OperatorToken, ExpectedPrattSlot::Operand],
		),
		OperatorPosition::Infix { .. } => (
			"infix",
			vec![
				ExpectedPrattSlot::Operand,
				ExpectedPrattSlot::OperatorToken,
				ExpectedPrattSlot::Operand,
			],
		),
		OperatorPosition::Postfix { .. } => (
			"postfix",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::OperatorToken],
		),
		OperatorPosition::Ternary { .. } => (
			"ternary",
			vec![
				ExpectedPrattSlot::Operand,
				ExpectedPrattSlot::Operand,
				ExpectedPrattSlot::Operand,
			],
		),
		OperatorPosition::Index { .. } => (
			"index",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Operand],
		),
		OperatorPosition::OptionalIndex { .. } => (
			"optional-index",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Operands],
		),
		OperatorPosition::TailRule { rule, .. } => (
			"tail-rule",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Rule(rule)],
		),
		OperatorPosition::Call { .. } => (
			"call",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Operands],
		),
		OperatorPosition::Member { name, .. } => (
			"member",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Token(name)],
		),
		OperatorPosition::InfixSeq { .. } => (
			"infix-sequence",
			vec![ExpectedPrattSlot::Operand, ExpectedPrattSlot::Operand],
		),
	}
}

struct Compiler {
	terminal_idx: FxHashMap<String, usize>,
	terminal_names: Vec<String>,
	trivia_policy: TriviaPolicy,
	rule_idx: FxHashMap<usize, usize>,
	rule_names: Vec<String>,
	/// `rule_prods[rule] = alternatives`, each a flat `Vec<Symbol>` (`[]` = ε).
	rule_prods: Vec<Vec<Vec<Symbol>>>,
	/// `recovery_sets[rule] = annotated recovery terminal ids` (synthetics: none).
	recovery_sets: Vec<Vec<usize>>,
	/// `rule_transparent[rule] = true` for synthetic `Repeat` rules (no node).
	rule_transparent: Vec<bool>,
	/// `rule_greedy[rule] = true` for a synthetic `Optional` rule marked greedy ([`opt_greedy`]):
	/// the driver commits to the non-empty production wherever its first token is present, dropping
	/// the empty reading. Set only on `__opt_*` rules; every other rule is non-greedy.
	rule_greedy: Vec<bool>,
	/// `rule_role_capture[rule] = Some(role)` for the transparent epsilon action rule
	/// that marks an actually reached direct capture.
	rule_role_capture: Vec<Option<u32>>,
	/// One shared capture-action rule per generated role.
	role_capture_rules: FxHashMap<u32, usize>,
	/// Canonical generated role IDs owned by each concrete rule.
	rule_roles: Vec<Vec<u32>>,
	/// `pratt_specs[rule] = Some` for a Pratt expression rule (by original rule id).
	pratt_specs: Vec<Option<PrattSpec>>,
	/// `terminal_modes[terminal] = the lexer-mode indices the terminal lives in`.
	terminal_modes: Vec<Vec<usize>>,
	/// `mode name → index`, for resolving a rule's pinned mode.
	mode_index: FxHashMap<String, usize>,
	/// `rule_mode_name[rule] = Some(mode)` if the (original) rule is pinned to a lexer
	/// mode via `Rule::in_mode`; `None` if it inherits. Indexed by original rule id;
	/// synthetic rules (never pinned) are treated as inheriting.
	rule_mode_name: Vec<Option<String>>,
	/// Number of distinct lexer modes (mode 0 is the default).
	mode_count: usize,
	/// `terminal_contextual[terminal] = the fallback (identifier) terminal id` for a
	/// contextual keyword, else `usize::MAX`.
	terminal_contextual: Vec<usize>,
	/// `terminal_member_contextual[terminal] = the fallback (identifier) terminal id`
	/// for a member-name keyword (`obj.class`), else `usize::MAX`.
	terminal_member_contextual: Vec<usize>,
	/// `terminal_assertion[terminal] = true` for a zero-width assertion: nullable, empty FIRST,
	/// never lexed. Kept for the compiler's own FIRST-set logic; the table derives it from
	/// [`terminal_predicate`](Self::terminal_predicate) instead.
	terminal_assertion: Vec<bool>,
	/// `terminal_predicate[terminal] = Some(predicate)` for a zero-width assertion, `None`
	/// otherwise — the guard the driver evaluates against the lookahead.
	terminal_predicate: Vec<Option<Predicate>>,
	role_ids: FxHashMap<(String, String), u32>,
	role_cardinality: FxHashMap<u32, Cardinality>,
}

impl Compiler {
	fn new(terminals: &[Terminal], rules: &[Rule], trivia_policy: TriviaPolicy) -> Self {
		let ModeLayout {
			mode_count,
			terminal_modes,
			mode_index,
			..
		} = mode_layout(terminals);

		let mut terminal_idx = FxHashMap::default();
		let mut terminal_names = Vec::new();
		let mut terminal_assertion = Vec::new();
		let mut contextual_value: Vec<Option<String>> = Vec::new();
		let mut member_value: Vec<Option<String>> = Vec::new();
		let mut guard_value: Vec<Option<Guard>> = Vec::new();
		for t in terminals {
			terminal_idx.entry(t.value().to_owned()).or_insert_with(|| {
				let id = terminal_names.len();
				terminal_names.push(t.name().to_owned());
				terminal_assertion.push(t.is_assertion());
				contextual_value.push(t.contextual_fallback().map(str::to_owned));
				member_value.push(t.member_fallback().map(str::to_owned));
				guard_value.push(t.guard().cloned());
				id
			});
		}
		// Resolve each contextual keyword's fallback (the identifier terminal) to its id;
		// `usize::MAX` means "not a contextual keyword".
		let terminal_contextual: Vec<usize> = contextual_value
			.iter()
			.map(|v| v.as_deref().map_or(usize::MAX, |val| terminal_idx[val]))
			.collect();
		// Same, for member-name keywords (`obj.class`): the fallback is the identifier
		// terminal they re-kind to in member-access position; `usize::MAX` = not one.
		let terminal_member_contextual: Vec<usize> = member_value
			.iter()
			.map(|v| v.as_deref().map_or(usize::MAX, |val| terminal_idx[val]))
			.collect();
		// Lower each assertion's guard (terminal references) into the runtime predicate
		// (terminal ids the driver evaluates against the lookahead).
		let terminal_predicate: Vec<Option<Predicate>> = guard_value
			.iter()
			.map(|g| g.as_ref().map(|g| lower_guard(g, &terminal_idx)))
			.collect();

		let mut rule_idx = FxHashMap::default();
		let mut rule_names = Vec::with_capacity(rules.len());
		let mut recovery_sets = Vec::with_capacity(rules.len());
		let rule_mode_name: Vec<Option<String>> = rules.iter().map(|r| r.mode()).collect();
		for (i, r) in rules.iter().enumerate() {
			rule_idx.insert(r.key(), i);
			rule_names.push(r.name().to_owned());

			let mut recovery: Vec<usize> = r
				.recovery()
				.iter()
				.map(|t| terminal_idx[t.value()])
				.collect();
			recovery.sort_unstable();
			recovery.dedup();
			recovery_sets.push(recovery);
		}

		let mut canonical_roles = resolve_roles(rules)
			.into_iter()
			.flat_map(|(owner, roles)| roles.into_iter().map(move |role| (owner.clone(), role)))
			.collect::<Vec<_>>();
		canonical_roles.sort_by(|(left_owner, left), (right_owner, right)| {
			(left_owner.as_str(), left.name.as_str()).cmp(&(right_owner.as_str(), right.name.as_str()))
		});
		let mut rule_roles = vec![Vec::new(); rules.len()];
		let mut role_ids = FxHashMap::default();
		let mut role_cardinality = FxHashMap::default();
		for (index, (owner, role)) in canonical_roles.into_iter().enumerate() {
			let role_id = index as u32;
			if let Some(rule) = rules.iter().position(|rule| rule.name() == owner) {
				rule_roles[rule].push(role_id);
			}
			role_cardinality.insert(role_id, role.cardinality);
			role_ids.insert((owner, role.name), role_id);
		}

		Self {
			terminal_idx,
			terminal_names,
			trivia_policy,
			rule_idx,
			rule_names,
			rule_prods: vec![Vec::new(); rules.len()],
			recovery_sets,
			rule_transparent: vec![false; rules.len()],
			rule_greedy: vec![false; rules.len()],
			rule_role_capture: vec![None; rules.len()],
			role_capture_rules: FxHashMap::default(),
			rule_roles,
			pratt_specs: vec![None; rules.len()],
			terminal_modes,
			mode_count,
			terminal_contextual,
			terminal_member_contextual,
			terminal_assertion,
			terminal_predicate,
			role_ids,
			role_cardinality,
			mode_index,
			rule_mode_name,
		}
	}

	/// The lexer-mode index `rule` is pinned to (via `Rule::in_mode`), or `None` if it inherits
	/// its caller's mode. Available during FOLLOW computation because it reads only the pinned
	/// mode *names*, not the resolved `lex_mode` table (which is built later).
	fn pinned_mode(&self, rule: usize) -> Option<usize> {
		self
			.rule_mode_name
			.get(rule)
			.and_then(Option::as_ref)
			.map(|name| self.mode_index[name])
	}

	/// Lower a builder `Pratt` (terminal/rule references) into the runtime
	/// [`PrattSpec`] (terminal/rule *ids*) the table carries.
	fn resolve_pratt_roles(&self, op: &PrattOperator) -> Result<Vec<u32>, PrattRoleLayoutError> {
		let (form, expected) = expected_pratt_slots(&op.operator_position);
		let mut remaining = op.roles.iter().collect::<Vec<_>>();
		let mut resolved = Vec::with_capacity(expected.len());
		for slot in &expected {
			let Some(index) = remaining.iter().position(|role| slot.matches(&role.slot)) else {
				return Err(PrattRoleLayoutError {
					node: op.node.name().to_owned(),
					operator: op.terminal.name().to_owned(),
					form: form.to_owned(),
					expected: expected.iter().map(|slot| slot.label()).collect(),
					actual: op.roles.iter().map(role_slot_label).collect(),
				});
			};
			resolved.push(remaining.remove(index));
		}
		if !remaining.is_empty() {
			return Err(PrattRoleLayoutError {
				node: op.node.name().to_owned(),
				operator: op.terminal.name().to_owned(),
				form: form.to_owned(),
				expected: expected.iter().map(|slot| slot.label()).collect(),
				actual: op.roles.iter().map(role_slot_label).collect(),
			});
		}

		Ok(
			resolved
				.into_iter()
				.map(|role| self.role_ids[&(op.node.name().to_owned(), role.name.clone())])
				.collect(),
		)
	}

	fn build_pratt_spec(&self, pratt: &Pratt) -> Result<PrattSpec, LanguageError> {
		let atom = match pratt.atom.as_ref() {
			Expression::Terminal(t) => Some(PrattAtom::Terminal(self.terminal_idx[t.value()])),
			Expression::Rule(r) => Some(PrattAtom::Rule(self.rule_idx[&r.key()])),
			_ => None, // an atom is a single terminal or rule; anything else has no operand
		};

		let mut resolved_roles = Vec::with_capacity(pratt.operators.len());
		let mut role_errors = Vec::new();
		for op in &pratt.operators {
			match self.resolve_pratt_roles(op) {
				Ok(roles) => resolved_roles.push(Some(roles)),
				Err(error) => {
					role_errors.push(error);
					resolved_roles.push(None);
				}
			}
		}
		if !role_errors.is_empty() {
			return Err(LanguageError::InvalidPrattRoleLayout(role_errors));
		}

		let mut prefix = Vec::new();
		let mut led = Vec::new();
		for (op, roles) in pratt.operators.iter().zip(resolved_roles) {
			let terminal = self.terminal_idx[op.terminal.value()];
			let node_rule = self.rule_idx[&op.node.key()];
			let term = |t: &Terminal| self.terminal_idx[t.value()];
			let roles = roles.expect("Pratt roles were validated above");
			match &op.operator_position {
				OperatorPosition::Prefix { right_bp } => {
					let [operator, operand] = roles.as_slice() else {
						unreachable!("validated prefix role layout")
					};
					prefix.push(PrattPrefix {
						terminal,
						right_bp: *right_bp,
						node_rule,
						roles: [*operator, *operand],
					});
				}
				OperatorPosition::Infix { left_bp, right_bp } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: *right_bp,
					node_rule,
					form: LedForm::Infix,
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::Postfix { left_bp, guard } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::Postfix,
					guard: guard.as_ref().map(|g| lower_guard(g, &self.terminal_idx)),
					roles: roles.clone(),
				}),
				OperatorPosition::Ternary {
					left_bp,
					right_bp,
					separator,
					mid,
				} => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: *right_bp,
					node_rule,
					form: LedForm::Ternary {
						separator: term(separator),
						mid: self.rule_idx[&mid.key()],
					},
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::Index { left_bp, close } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::Index { close: term(close) },
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::Call {
					left_bp,
					separator,
					close,
				} => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::Call {
						separator: term(separator),
						close: term(close),
					},
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::Member { left_bp, name } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::Member { name: term(name) },
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::OptionalIndex { left_bp, close } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::OptionalIndex { close: term(close) },
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::TailRule { left_bp, rule } => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: 0,
					node_rule,
					form: LedForm::Tail {
						rule: self.rule_idx[&rule.key()],
					},
					guard: None,
					roles: roles.clone(),
				}),
				OperatorPosition::InfixSeq {
					left_bp,
					right_bp,
					tail,
				} => led.push(PrattLed {
					terminal,
					left_bp: *left_bp,
					right_bp: *right_bp,
					node_rule,
					form: LedForm::InfixSeq {
						tail: tail.iter().map(term).collect(),
					},
					guard: None,
					roles: roles.clone(),
				}),
			}
		}

		Ok(PrattSpec { atom, prefix, led })
	}

	/// Normalize `expr` into a list of flat alternative productions. Errors only if a
	/// `pratt(...)` appears nested inside another expression (see [`normalize_body`], which
	/// attaches the offending rule name).
	///
	/// [`normalize_body`]: Self::normalize_body
	fn normalize(
		&mut self,
		expr: &Expression,
		role_plan: &RolePlan,
	) -> Result<Vec<Vec<Symbol>>, LanguageError> {
		let productions = match expr {
			Expression::Terminal(t) => {
				vec![vec![Symbol::Terminal(self.terminal_idx[t.value()])]]
			}
			Expression::NameSlot(t) => {
				vec![vec![Symbol::NameSlot(self.terminal_idx[t.value()])]]
			}
			Expression::Rule(r) => {
				vec![vec![Symbol::NonTerminal(self.rule_idx[&r.key()])]]
			}
			// Only a `named` expression whose direct child is a terminal or rule is a
			// generated role. Compound wrappers are transparent grouping annotations;
			// their nested direct captures are normalized normally.
			Expression::Named(_, _, inner) => self.normalize(inner, role_plan)?,
			Expression::Optional { inner, greedy } => {
				// Introduce a synthetic rule:  O = inner | ε.
				//
				// Inlining the ε alternative here instead would duplicate it across
				// any preceding sequence prefix (`A opt(B)` → `A B | A`), giving two
				// productions with the same FIRST(A) — a spurious LL(1) conflict on
				// every optional that follows a non-empty prefix. Deferring the choice
				// to its own rule keeps it a single `inner` vs `ε` decision on
				// FIRST(inner) vs FOLLOW(O), mirroring `Repeat`.
				let s = self.rule_prods.len();
				self.rule_prods.push(Vec::new()); // reserve slot `s`
				self.rule_names.push(format!("__opt_{s}"));
				self.recovery_sets.push(Vec::new());
				self.rule_transparent.push(true);
				// A greedy optional carries its declared preference on the synthetic rule; the driver
				// reads it to drop the ε reading when `inner`'s first token is present.
				self.rule_greedy.push(*greedy);
				self.rule_role_capture.push(None);
				self.rule_roles.push(Vec::new());

				let mut prods = self.normalize(inner, role_plan)?;
				prods.push(Vec::new()); // ε

				self.rule_prods[s] = prods;

				vec![vec![Symbol::NonTerminal(s)]]
			}
			Expression::Alternate(arms) | Expression::Category(arms) => {
				let mut alts = Vec::new();
				for arm in arms {
					alts.extend(self.normalize(arm, role_plan)?);
				}
				alts
			}
			Expression::Sequence(parts) => {
				// Cartesian product: fold each part's alternatives into a growing
				// set of prefix sequences.
				let mut result: Vec<Vec<Symbol>> = vec![Vec::new()];
				for part in parts {
					let part_alts = self.normalize(part, role_plan)?;
					let mut next = Vec::with_capacity(result.len() * part_alts.len());
					for prefix in &result {
						for alt in &part_alts {
							let mut combined = prefix.clone();
							combined.extend_from_slice(alt);
							next.push(combined);
						}
					}
					result = next;
				}
				result
			}
			Expression::Repeat(inner) => {
				// Introduce a synthetic, right-recursive rule:
				//   S = inner S | ε      (i.e. inner*)
				let s = self.rule_prods.len();
				self.rule_prods.push(Vec::new()); // reserve slot `s`
				self.rule_names.push(format!("__rep_{s}"));
				self.recovery_sets.push(Vec::new());
				self.rule_transparent.push(true);
				self.rule_greedy.push(false);
				self.rule_role_capture.push(None);
				self.rule_roles.push(Vec::new());

				let inner_alts = self.normalize(inner, role_plan)?;
				let mut prods: Vec<Vec<Symbol>> = inner_alts
					.into_iter()
					.map(|mut syms| {
						syms.push(Symbol::NonTerminal(s));
						syms
					})
					.collect();
				prods.push(Vec::new()); // ε / stop

				self.rule_prods[s] = prods;

				vec![vec![Symbol::NonTerminal(s)]]
			}
			Expression::Pratt(_) => {
				// A Pratt rule is compiled to a `PrattSpec` at the rule level (see
				// `compile_inner`), never normalized into productions. Nesting `pratt(…)`
				// inside another expression is unsupported — it must be a rule body. The
				// rule name is filled in by `normalize_body`.
				return Err(LanguageError::NestedPratt(String::new()));
			}
		};

		let productions = self.mark_role_capture(expr, productions, role_plan);
		Ok(wrap_role_region(expr, productions, &role_plan.regions))
	}

	/// [`normalize`](Self::normalize) a rule's body, tagging a nested-`pratt` error with the
	/// rule's name (the recursive `normalize` cannot see it). `normalize`'s only error is the
	/// nested-`pratt` one; the fallthrough arm keeps this robust if that ever changes.
	fn normalize_body(
		&mut self,
		expr: &Expression,
		rule_name: &str,
	) -> Result<Vec<Vec<Symbol>>, LanguageError> {
		let role_plan = self.role_plan(expr, rule_name);
		self.normalize(expr, &role_plan).map_err(|e| match e {
			LanguageError::NestedPratt(_) => LanguageError::NestedPratt(rule_name.to_owned()),
			other => other,
		})
	}

	/// Select one parser-action region for each ordinary generated role in `owner`.
	///
	/// A role can have several direct captures (the usual `first (sep rest)*` list
	/// shape). Its base region is their lowest common expression. Any enclosing
	/// `Many` role first promotes through the outermost repeat shared by all of its
	/// captures, ensuring one boundary spans every iteration. The nearest enclosing
	/// nullable, repeated, or alternative expression is then selected so actions
	/// execute at the capture's grammatical slot even when it is absent or repeats
	/// zero times. The owning node's preseeded boundary remains the fallback when an
	/// outer alternative never reaches that region at all.
	fn role_plan(&self, expr: &Expression, owner: &str) -> RolePlan {
		let mut nodes = FxHashMap::<Vec<usize>, &Expression>::default();
		let mut captures = FxHashMap::<String, Vec<Vec<usize>>>::default();
		collect_role_region_inputs(expr, &mut Vec::new(), &mut nodes, &mut captures);

		let mut plan = RolePlan::default();
		for (name, paths) in captures {
			let Some(role) = self.role_ids.get(&(owner.to_owned(), name)) else {
				continue;
			};
			for path in &paths {
				let expression = nodes[path];
				plan
					.captures
					.entry(expression as *const Expression as usize)
					.or_default()
					.push(*role);
			}
			let mut region = lowest_common_region(&paths);
			if self.role_cardinality.get(role) == Some(&Cardinality::Many) {
				for depth in 0..=region.len() {
					let ancestor = &region[..depth];
					if nodes
						.get(ancestor)
						.is_some_and(|expression| matches!(expression, Expression::Repeat(_)))
					{
						region.truncate(depth);
						break;
					}
				}
			}
			for depth in (0..=region.len()).rev() {
				let ancestor = &region[..depth];
				if nodes.get(ancestor).is_some_and(|expression| {
					matches!(
						expression,
						Expression::Optional { .. }
							| Expression::Repeat(_)
							| Expression::Alternate(_)
							| Expression::Category(_)
					)
				}) {
					region.truncate(depth);
					break;
				}
			}

			let expression = nodes[&region];
			plan
				.regions
				.entry(expression as *const Expression as usize)
				.or_default()
				.push(*role);
		}
		for roles in plan.regions.values_mut() {
			roles.sort_unstable();
		}
		for roles in plan.captures.values_mut() {
			roles.sort_unstable();
		}
		plan
	}

	fn mark_role_capture(
		&mut self,
		expression: &Expression,
		productions: Vec<Vec<Symbol>>,
		role_plan: &RolePlan,
	) -> Vec<Vec<Symbol>> {
		let Some(roles) = role_plan
			.captures
			.get(&(expression as *const Expression as usize))
		else {
			return productions;
		};
		let capture_rules = roles
			.iter()
			.map(|&role| Symbol::NonTerminal(self.role_capture_rule(role)))
			.collect::<Vec<_>>();
		productions
			.into_iter()
			.map(|symbols| {
				// The first marker refines the collection start; the matching marker
				// after the direct capture refines its end. Repeated occurrences reuse
				// the same pair so the final marker remains immediately after the last
				// reached item rather than after trailing syntax in a promoted region.
				capture_rules
					.iter()
					.copied()
					.chain(symbols)
					.chain(capture_rules.iter().copied())
					.collect()
			})
			.collect()
	}

	fn role_capture_rule(&mut self, role: u32) -> usize {
		if let Some(&rule) = self.role_capture_rules.get(&role) {
			return rule;
		}
		let rule = self.rule_prods.len();
		self.rule_names.push(format!("__role_capture_{role}"));
		self.rule_prods.push(vec![Vec::new()]);
		self.recovery_sets.push(Vec::new());
		self.rule_transparent.push(true);
		self.rule_greedy.push(false);
		self.rule_role_capture.push(Some(role));
		self.rule_roles.push(Vec::new());
		self.role_capture_rules.insert(role, rule);
		rule
	}

	fn build(self, allow_conflicts: bool) -> Result<ParseTable, LanguageError> {
		let terminal_count = self.terminal_names.len();
		let rule_count = self.rule_prods.len();
		let total_cols = terminal_count + 1;

		// Reverse of `terminal_member_contextual`: for each identifier, the name-fallback
		// keywords that re-kind to it. A `NameSlot` for that identifier has all of them in FIRST,
		// so a keyword lookahead dispatches into the slot's production.
		let mut name_fallback_of: Vec<Vec<usize>> = vec![Vec::new(); terminal_count];
		for (keyword, &ident) in self.terminal_member_contextual.iter().enumerate() {
			if ident != usize::MAX {
				name_fallback_of[ident].push(keyword);
			}
		}

		// ── FIRST sets ─────────────────────────────────────────────────────
		let mut first_nullable: Vec<bool> = vec![false; rule_count];
		let mut first_tokens: Vec<HashSet<usize>> = vec![HashSet::new(); rule_count];

		let mut changed = true;
		while changed {
			changed = false;
			for r in 0..rule_count {
				for alt in &self.rule_prods[r] {
					let (null, tokens) = first_of_prod(
						alt,
						&first_nullable,
						&first_tokens,
						&self.terminal_assertion,
						&name_fallback_of,
					);
					if null && !first_nullable[r] {
						first_nullable[r] = true;
						changed = true;
					}
					for t in tokens {
						if first_tokens[r].insert(t) {
							changed = true;
						}
					}
				}
				// A Pratt rule has no productions, so its FIRST must be seeded: an
				// expression begins with a prefix operator or its atom. Without this, any
				// `alt` dispatching to a rule that *contains* an expression (e.g.
				// `statement -> expression-stmt` on `!`/`a`) would have an empty cell.
				if let Some(Some(spec)) = self.pratt_specs.get(r) {
					let mut seeds: Vec<usize> = spec.prefix.iter().map(|op| op.terminal).collect();
					match spec.atom {
						Some(PrattAtom::Terminal(at)) => seeds.push(at),
						Some(PrattAtom::Rule(a)) => seeds.extend(first_tokens[a].iter().copied()),
						None => {}
					}
					for t in seeds {
						if first_tokens[r].insert(t) {
							changed = true;
						}
					}
				}
			}
		}

		// ── FOLLOW sets ────────────────────────────────────────────────────
		let mut follow: Vec<HashSet<usize>> = vec![HashSet::new(); rule_count];
		follow[0].insert(terminal_count); // EOF ∈ FOLLOW(start)

		let mut changed = true;
		while changed {
			changed = false;
			for r in 0..rule_count {
				for alt in &self.rule_prods[r] {
					for i in 0..alt.len() {
						if let Symbol::NonTerminal(s) = alt[i] {
							let (suffix_null, suffix_first) = first_of_prod(
								&alt[i + 1..],
								&first_nullable,
								&first_tokens,
								&self.terminal_assertion,
								&name_fallback_of,
							);

							for t in &suffix_first {
								if follow[s].insert(*t) {
									changed = true;
								}
							}

							if suffix_null {
								let parent: Vec<usize> = follow[r].iter().copied().collect();
								for t in parent {
									if follow[s].insert(t) {
										changed = true;
									}
								}
							}
						}
					}
				}

				// A Pratt rule has no productions, so the loop above never propagates
				// FOLLOW to its atom. But an operand (which bottoms out at the atom) can be
				// followed by an operator token (a led trigger or its tail — `|`, `[`, `]`,
				// `:`, `,`, `)`, `.`) or by whatever follows the whole Pratt expression. Seed
				// FOLLOW(atom) with all of those, or a nullable suffix inside an atom rule
				// (e.g. a `type-reference`'s trailing `opt(<…>)`) has no valid stop token.
				if let Some(Some(spec)) = self.pratt_specs.get(r) {
					let mut seeds: Vec<usize> = pratt_operand_followers(spec);
					seeds.extend(follow[r].iter().copied());
					if let Some(PrattAtom::Rule(atom)) = spec.atom {
						for &t in &seeds {
							if follow[atom].insert(t) {
								changed = true;
							}
						}
					}
					// A `Tail`/`Cast` led parses a whole *rule* as its tail (e.g. `as Type`,
					// `T extends U ? X : Y`). The climb then continues, so the tail rule can be
					// followed by any operator that continues the climb (or whatever follows the
					// whole Pratt expression) — exactly the atom's seeds. The normal production
					// loop never sees this (a Pratt led is not a production), so seed it here.
					// Without it, the tail's own inner nullable rules (e.g. `type-reference`'s
					// qualified-name `repeat`) cannot *reduce* before a following operator, so
					// `x as T ?? y` / `x as T === y` fail to parse.
					//
					// A nullable rule reduces by lexing the lookahead in *its own* mode, and
					// for a nullable rule FOLLOW also feeds the per-rule lex mode — so only seed
					// tokens the tail rule's default lexer can read (those sharing the default
					// mode 0). This drops the division-only `/`: `x as T / y` would need the
					// type rules to lex `/` in their (regex-allowed) mode, which they can't, and
					// seeding it would make the type rules lexically ambiguous. (Such a `/` after
					// a cast is a rarer, genuinely mode-crossing case.)
					for led in &spec.led {
						if let LedForm::Tail { rule: tail } = led.form {
							// The tail rule reduces by lexing its lookahead in the mode it runs in, so
							// only seed tokens that mode can read. That is the tail's own pinned mode if
							// it has one, else the pratt rule's (the tail is entered from this led), else
							// mode 0 for a fully-inheriting chain rooted at the default.
							let tail_mode = self
								.pinned_mode(tail)
								.or_else(|| self.pinned_mode(r))
								.unwrap_or(0);
							for &t in &seeds {
								let mode_ok = t >= terminal_count
									|| self
										.terminal_modes
										.get(t)
										.is_some_and(|m| m.contains(&tail_mode));
								if mode_ok && follow[tail].insert(t) {
									changed = true;
								}
							}
						}
					}
				}
			}
		}

		let follow_sets: Vec<Vec<usize>> = follow
			.into_iter()
			.map(|s| {
				let mut v: Vec<usize> = s.into_iter().collect();
				v.sort_unstable();
				v
			})
			.collect();

		// ── Parse table ────────────────────────────────────────────────────
		// Collect *all* productions viable in each cell. An LL(1) cell ends up
		// with one; a conflict cell with several. `entries` keeps the first (so the
		// deterministic driver stays well-defined); conflict cells are recorded
		// separately for the forking driver.
		let mut cell_prods: Vec<Vec<usize>> = vec![Vec::new(); rule_count * total_cols];
		let mut productions: Vec<Vec<Symbol>> = Vec::new();

		for r in 0..rule_count {
			for alt in &self.rule_prods[r] {
				let prod_idx = productions.len();
				let (null, first_of_alt) = first_of_prod(
					alt,
					&first_nullable,
					&first_tokens,
					&self.terminal_assertion,
					&name_fallback_of,
				);

				// The slots this production claims: FIRST(alt), plus FOLLOW(r) when
				// the production can derive ε. A set, so a slot in both is claimed once.
				let mut slots = first_of_alt;
				if null {
					slots.extend(follow_sets[r].iter().copied());
				}
				for &t in &slots {
					cell_prods[r * total_cols + t].push(prod_idx);
				}

				productions.push(alt.clone());
			}
		}

		let mut entries: Vec<Option<usize>> = vec![None; rule_count * total_cols];
		let mut conflict_cells: Vec<(usize, Vec<usize>)> = Vec::new();
		let mut conflicts: Vec<Conflict> = Vec::new();
		for (cell, prods) in cell_prods.iter().enumerate() {
			entries[cell] = prods.first().copied();
			if prods.len() > 1 {
				// Sorted by cell index (enumerate order), as `lookup_all` expects.
				conflict_cells.push((cell, prods.clone()));
				conflicts.push(Conflict {
					rule: self.rule_names[cell / total_cols].clone(),
					terminal: self.terminal_name(cell % total_cols),
				});
			}
		}

		if !conflict_cells.is_empty() && !allow_conflicts {
			return Err(LanguageError::NotLl1(conflicts));
		}

		// ── Lexer mode per rule ────────────────────────────────────────────
		//
		// A rule is either *pinned* to a lexer mode (via `Rule::in_mode`) — it switches
		// the active mode on entry — or *inherits* the mode active at its call site (the
		// common case). Inheritance is encoded as the sentinel `INHERIT`; the parser
		// resolves it to the active mode at run time. This lets a rule shared between
		// contexts (e.g. `atom` reached from statement position and from inside a
		// parenthesised expression) lex correctly in each, while a rule that *establishes*
		// a context pins the mode its body runs in.
		const INHERIT: usize = usize::MAX;

		// Resolve each rule's pin (mode name → index), validating the name. Only original
		// rules can be pinned; synthetic (`Repeat`/`Optional`) rules always inherit.
		let mut pin: Vec<Option<usize>> = vec![None; rule_count];
		let mut unknown_modes: Vec<String> = Vec::new();
		for (r, name) in self.rule_mode_name.iter().enumerate() {
			let Some(name) = name else { continue };
			match self.mode_index.get(name) {
				Some(&m) => pin[r] = Some(m),
				None => unknown_modes.push(format!("`{name}` (rule `{}`)", self.rule_names[r])),
			}
		}
		if !unknown_modes.is_empty() {
			return Err(LanguageError::UnknownMode(unknown_modes));
		}

		let lex_mode: Vec<usize> = pin.iter().map(|p| p.unwrap_or(INHERIT)).collect();

		// Propagate the set of modes each rule can be *entered* in, from the root outward.
		// The root enters in its pinned mode, or the default. A rule referenced in A's body
		// is entered in `body_mode(A)` — A's pinned mode if pinned, else the modes A is
		// itself entered in. Fixed-point over the rule-reference graph.
		let body_mode = |entry: &[HashSet<usize>], r: usize| -> HashSet<usize> {
			match pin[r] {
				Some(m) => HashSet::from([m]),
				None => entry[r].clone(),
			}
		};
		let mut entry: Vec<HashSet<usize>> = vec![HashSet::new(); rule_count];
		entry[0].insert(pin[0].unwrap_or(0));
		let mut changed = true;
		while changed {
			changed = false;
			for a in 0..rule_count {
				let modes = body_mode(&entry, a);
				for b in rule_refs(
					&self.rule_prods[a],
					self.pratt_specs.get(a).and_then(Option::as_ref),
				) {
					for &m in &modes {
						if entry[b].insert(m) {
							changed = true;
						}
					}
				}
			}
		}

		// Static soundness check: every terminal a rule can have as lookahead while its own
		// mode is active — its FIRST tokens, plus every terminal directly in its productions
		// — must be available in each mode the rule's body runs in. Assertions match no bytes
		// and so are exempt. A violation means an inherited rule reaches a mode that can't
		// lex one of its tokens; the fix is `in_modes` on the terminal or a pin on the rule.
		let mut mode_errors: Vec<String> = Vec::new();
		for (r, first) in first_tokens.iter().enumerate().take(rule_count) {
			let modes = body_mode(&entry, r);
			let mut needed: HashSet<usize> = first
				.iter()
				.copied()
				.filter(|&t| t < terminal_count)
				.collect();
			needed.extend(direct_terminals(
				&self.rule_prods[r],
				self.pratt_specs.get(r).and_then(Option::as_ref),
			));
			for &t in &needed {
				if self.terminal_assertion.get(t).copied().unwrap_or(false) {
					continue;
				}
				for &m in &modes {
					if !self.terminal_modes[t].contains(&m) {
						mode_errors.push(format!(
							"terminal `{}` needed by rule `{}` is not in lexer mode `{}`",
							self.terminal_names[t],
							self.rule_names[r],
							mode_name(&self.mode_index, m),
						));
					}
				}
			}
		}
		if !mode_errors.is_empty() {
			mode_errors.sort();
			mode_errors.dedup();
			return Err(LanguageError::ModeMismatch(mode_errors));
		}

		let mut table = ParseTable::new(
			terminal_count,
			rule_count,
			self.rule_names,
			self.terminal_names,
			entries,
			productions,
			conflict_cells,
			follow_sets,
			self.recovery_sets,
			self.rule_transparent,
			self.rule_greedy,
			lex_mode,
			self.mode_count,
			self.trivia_policy,
			self.terminal_contextual,
			self.terminal_member_contextual,
			self.terminal_predicate,
		);
		table.set_role_captures(self.rule_role_capture);
		table.set_rule_roles(self.rule_roles);
		// Pratt specs are by original rule id; pad to the final rule count (synthetic
		// `Repeat`/`Optional` rules, appended during normalize, are never Pratt rules).
		let mut pratt_specs = self.pratt_specs;
		pratt_specs.resize(rule_count, None);
		table.set_pratt_specs(pratt_specs);
		Ok(table)
	}

	fn terminal_name(&self, slot: usize) -> String {
		self
			.terminal_names
			.get(slot)
			.cloned()
			.unwrap_or_else(|| "<eof>".to_owned())
	}
}

#[derive(Default)]
struct RolePlan {
	regions: FxHashMap<usize, Vec<u32>>,
	captures: FxHashMap<usize, Vec<u32>>,
}

fn collect_role_region_inputs<'a>(
	expression: &'a Expression,
	path: &mut Vec<usize>,
	nodes: &mut FxHashMap<Vec<usize>, &'a Expression>,
	captures: &mut FxHashMap<String, Vec<Vec<usize>>>,
) {
	nodes.insert(path.clone(), expression);
	match expression {
		Expression::Named(name, _, inner) => {
			if matches!(
				inner.as_ref(),
				Expression::Terminal(_) | Expression::Rule(_) | Expression::NameSlot(_)
			) {
				captures.entry(name.clone()).or_default().push(path.clone());
			}
			path.push(0);
			collect_role_region_inputs(inner, path, nodes, captures);
			path.pop();
		}
		Expression::Optional { inner, .. } | Expression::Repeat(inner) => {
			path.push(0);
			collect_role_region_inputs(inner, path, nodes, captures);
			path.pop();
		}
		Expression::Sequence(items) | Expression::Alternate(items) => {
			for (index, item) in items.iter().enumerate() {
				path.push(index);
				collect_role_region_inputs(item, path, nodes, captures);
				path.pop();
			}
		}
		// Category and Pratt members do not declare ordinary roles for their
		// transparent owner. Pratt product roles are handled by the runtime climb.
		Expression::Pratt(_)
		| Expression::Category(_)
		| Expression::Terminal(_)
		| Expression::Rule(_)
		| Expression::NameSlot(_) => {}
	}
}

fn lowest_common_region(paths: &[Vec<usize>]) -> Vec<usize> {
	let mut region = paths.first().cloned().unwrap_or_default();
	for path in &paths[1..] {
		let shared = region
			.iter()
			.zip(path)
			.take_while(|(left, right)| left == right)
			.count();
		region.truncate(shared);
	}
	region
}

fn wrap_role_region(
	expression: &Expression,
	productions: Vec<Vec<Symbol>>,
	role_regions: &FxHashMap<usize, Vec<u32>>,
) -> Vec<Vec<Symbol>> {
	let Some(roles) = role_regions.get(&(expression as *const Expression as usize)) else {
		return productions;
	};
	productions
		.into_iter()
		.map(|symbols| {
			let mut wrapped = Vec::with_capacity(symbols.len() + roles.len() * 2);
			wrapped.extend(roles.iter().copied().map(Symbol::RoleStart));
			wrapped.extend(symbols);
			wrapped.extend(roles.iter().rev().copied().map(Symbol::RoleEnd));
			wrapped
		})
		.collect()
}

/// Compute FIRST(prod) from a flat production slice.
///
/// Returns `(nullable, set_of_terminal_ids)` where `nullable` is true when the
/// entire production can derive the empty string.
fn first_of_prod(
	prod: &[Symbol],
	first_nullable: &[bool],
	first_tokens: &[HashSet<usize>],
	terminal_assertion: &[bool],
	name_fallback_of: &[Vec<usize>],
) -> (bool, HashSet<usize>) {
	let mut tokens: HashSet<usize> = HashSet::new();
	for sym in prod {
		match sym {
			Symbol::Terminal(t) => {
				// A zero-width assertion contributes nothing to FIRST and is nullable, so
				// `[assertion, X]` is selected on FIRST(X) and the guard is checked at parse
				// time. Any other terminal terminates FIRST (it must be consumed).
				if terminal_assertion.get(*t).copied().unwrap_or(false) {
					continue;
				}
				tokens.insert(*t);
				return (false, tokens);
			}
			// A name slot must be consumed like a terminal, and contributes to FIRST both its
			// identifier and every name-fallback keyword that re-kinds to it — so a keyword
			// lookahead dispatches into the slot's production, not only an identifier one.
			Symbol::NameSlot(t) => {
				tokens.insert(*t);
				tokens.extend(name_fallback_of.get(*t).into_iter().flatten().copied());
				return (false, tokens);
			}
			Symbol::NonTerminal(r) => {
				tokens.extend(&first_tokens[*r]);
				if !first_nullable[*r] {
					return (false, tokens);
				}
			}
			Symbol::RoleStart(_) | Symbol::RoleEnd(_) => {}
		}
	}
	(true, tokens)
}

/// Terminals that can immediately follow an operand of a Pratt rule: every led
/// trigger (continue the climb) and every led tail token (close the enclosing form —
/// a ternary's `:`, an index/slice's `]`, a call's `,`/`)`). Seeded into the atom's
/// FOLLOW so a nullable suffix inside an atom rule has a valid stop token.
fn pratt_operand_followers(spec: &PrattSpec) -> Vec<usize> {
	let mut out = Vec::new();
	for led in &spec.led {
		out.push(led.terminal);
		match &led.form {
			LedForm::Infix | LedForm::Postfix | LedForm::Tail { .. } => {}
			LedForm::Ternary { separator, .. } => out.push(*separator),
			LedForm::Index { close } | LedForm::OptionalIndex { close } => out.push(*close),
			LedForm::Call { separator, close } => {
				out.push(*separator);
				out.push(*close);
			}
			LedForm::Member { name } => out.push(*name),
			LedForm::InfixSeq { tail } => out.extend(tail.iter().copied()),
		}
	}
	out
}

/// The rules a rule's body enters as subtrees: the non-terminals in its productions,
/// plus a Pratt rule's atom (when a rule), its led *tail* rules, and ternary
/// middle-operand rules. The bodyless operator-product nodes (`binary`/`unary`) are
/// omitted — they lex nothing, so they never establish a mode obligation.
fn rule_refs(prods: &[Vec<Symbol>], pratt: Option<&PrattSpec>) -> Vec<usize> {
	let mut refs = Vec::new();
	for alt in prods {
		for sym in alt {
			if let Symbol::NonTerminal(r) = sym {
				refs.push(*r);
			}
		}
	}
	if let Some(spec) = pratt {
		if let Some(PrattAtom::Rule(r)) = spec.atom {
			refs.push(r);
		}
		for led in &spec.led {
			match led.form {
				LedForm::Tail { rule } => refs.push(rule),
				LedForm::Ternary { mid, .. } => refs.push(mid),
				_ => {}
			}
		}
	}
	refs
}

/// The terminals a rule can have as lookahead while its own lexer mode is active: the
/// terminal symbols directly in its productions, plus a Pratt rule's operator triggers,
/// terminal atom, and led tail tokens (separators, closers, member names, the rebuilt
/// operator pieces). The caller unions this with the rule's FIRST set.
fn direct_terminals(prods: &[Vec<Symbol>], pratt: Option<&PrattSpec>) -> Vec<usize> {
	let mut terms = Vec::new();
	for alt in prods {
		for sym in alt {
			if let Symbol::Terminal(t) | Symbol::NameSlot(t) = sym {
				terms.push(*t);
			}
		}
	}
	if let Some(spec) = pratt {
		if let Some(PrattAtom::Terminal(t)) = spec.atom {
			terms.push(t);
		}
		for p in &spec.prefix {
			terms.push(p.terminal);
		}
		for led in &spec.led {
			terms.push(led.terminal);
			match &led.form {
				LedForm::Ternary { separator, .. } => terms.push(*separator),
				LedForm::Index { close } | LedForm::OptionalIndex { close } => terms.push(*close),
				LedForm::Call { separator, close } => {
					terms.push(*separator);
					terms.push(*close);
				}
				LedForm::Member { name } => terms.push(*name),
				LedForm::InfixSeq { tail } => terms.extend(tail.iter().copied()),
				LedForm::Infix | LedForm::Postfix | LedForm::Tail { .. } => {}
			}
		}
	}
	terms
}

/// The name of lexer mode `m` (the reverse of `mode_index`), for diagnostics.
fn mode_name(mode_index: &FxHashMap<String, usize>, m: usize) -> String {
	mode_index
		.iter()
		.find(|&(_, &i)| i == m)
		.map(|(name, _)| name.clone())
		.unwrap_or_else(|| format!("#{m}"))
}
