//! Role extraction — the input to the generated typed AST layer.
//!
//! A rule's grammar can label sub-expressions with [`named`](crate::named): the
//! role a child plays in that node (`if-statement`'s `condition`, `consequent`,
//! `alternate`). Those captures are ignored by the parse table but drive the
//! generated strong API: each `named("role", &target)` becomes a typed accessor
//! whose **cardinality** (one / optional / many) comes from whether the capture
//! sits inside an `opt`/`repeat`.

use crate::{
	codegen::{derive_mutator_base, role_method_names},
	expression::{PrattRole, RoleSlot},
	language_error::{CategoryMemberError, CategoryMemberShape, RoleCollision, RoleSelectorOverlap},
	Expression, Language, LanguageError, Rule,
};

/// How many of a role a node has — drives the accessor's return type
/// (one ⇒ `T`, optional ⇒ `Option<T>`, many ⇒ `Iterator<T>` / `list<T>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cardinality {
	One,
	Optional,
	Many,
}

/// What a role points at — another rule (a syntax node) or a terminal (a token).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleTarget {
	Rule(String),
	Terminal(String),
	/// Any token, regardless of kind — the operator token of a Pratt node, captured so
	/// `a + b` (`binary` with `+`) is distinguishable from `a * b` (`binary` with `*`).
	AnyToken,
}

/// A named child of a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
	pub name: String,
	pub target: RoleTarget,
	pub cardinality: Cardinality,
	/// An explicit singular for a `Many` role's collection mutators (`push_<item>`
	/// etc.), set via [`named_as`](crate::named_as). `None` means derive it from
	/// `name` by heuristic singularization. Ignored for non-`Many` roles.
	pub singular: Option<String>,
}

impl Language {
	/// The named roles of every rule that declares any (via [`named`](crate::named)),
	/// in rule order — computed once at construction and cached, with each `Many`
	/// role's collection-mutator base already resolved into [`Role::singular`].
	pub fn roles(&self) -> Vec<(String, Vec<Role>)> {
		self.roles.clone()
	}
}

/// Compute the named roles of every rule that declares any, in rule order. Rules
/// with no captures are omitted. (Pre-resolution: `Many` roles carry only an
/// explicit `named_as`/`PrattRole` singular, not the derived heuristic one.)
pub(crate) fn compute_roles(rules: &[Rule]) -> Vec<(String, Vec<Role>)> {
	let mut out = Vec::new();
	for rule in rules {
		let Some(expr) = rule.expression().clone() else {
			continue;
		};
		let mut roles = Vec::new();
		collect(&expr, false, false, &mut roles);
		let roles = merge(roles);
		if !roles.is_empty() {
			out.push((rule.name().to_owned(), roles));
		}
	}

	// A Pratt operator's node rule (`binary`/`unary`/`call`/…) has no body, so its
	// roles are synthesized from the operator declarations: operand sub-expressions
	// target the Pratt rule's *category* (its name), and token roles their terminal.
	// Operators producing the same node merge by role name (e.g. every `+`/`*` →
	// `binary { lhs, rhs }`).
	for rule in rules {
		let expression = rule.expression();
		let Some(Expression::Pratt(pratt)) = &*expression else {
			continue;
		};
		let category = rule.name();
		for op in &pratt.operators {
			let node = op.node.name().to_owned();
			let roles: Vec<Role> = op
				.roles
				.iter()
				.map(|role| pratt_role(role, category))
				.collect();
			match out.iter_mut().find(|(name, _)| *name == node) {
				Some((_, existing)) => {
					for role in roles {
						if !existing.iter().any(|r| r.name == role.name) {
							existing.push(role);
						}
					}
				}
				None => out.push((node, roles)),
			}
		}
	}

	out
}

/// [`compute_roles`], then eagerly resolve each `Many` rule-role's collection-mutator
/// base (the explicit `singular` if given, else the heuristic) *into* `Role::singular`.
/// After this, codegen reads a concrete singular and never re-runs inflection — so a
/// grammar validated as collision-free stays collision-free even if the process later
/// mutates `pluralizer`'s global rules.
pub(crate) fn resolve_roles(rules: &[Rule]) -> Vec<(String, Vec<Role>)> {
	let mut roles = compute_roles(rules);
	for (_, rule_roles) in &mut roles {
		for role in rule_roles {
			if role.cardinality == Cardinality::Many && matches!(role.target, RoleTarget::Rule(_)) {
				role.singular = Some(derive_mutator_base(role));
			}
		}
	}
	roles
}

/// Reject grammars where two roles in one rule generate the same AST method name,
/// which would emit duplicate methods and fail to compile. The usual culprit is
/// singularization — a `Many` role's `push_<singular>`/`insert_`/`remove_` mutator
/// (so `item` and `items` both yield `push_item`) — but a singularized mutator can
/// also clash with another role's accessor or mutator (a role named `push-item`
/// reads as `push_item`), so every generated method name is checked, not just the
/// `Many` bases. Operates on the resolved roles from [`resolve_roles`].
pub(crate) fn check_role_name_collisions(
	roles: &[(String, Vec<Role>)],
) -> Result<(), LanguageError> {
	let mut collisions = Vec::new();
	for (rule, rule_roles) in roles {
		// generated method name -> how many methods emit it, and which roles they came
		// from (deduplicated, first-seen order, for the message).
		let mut by_method: Vec<(String, usize, Vec<String>)> = Vec::new();
		for role in rule_roles {
			for method in role_method_names(role) {
				match by_method.iter_mut().find(|(m, _, _)| *m == method) {
					Some((_, count, names)) => {
						// Count every emission, including a second one from the *same* role.
						// A role emits an accessor and its mutators, and those can collide with
						// each other: `named_as("push_item", "item", ..)` names the accessor
						// `push_item` and the `Many` mutator `push_item` too. Attributing by
						// distinct role name missed that, so the grammar validated and the
						// generated AST then failed to compile with a duplicate method.
						*count += 1;
						if !names.contains(&role.name) {
							names.push(role.name.clone());
						}
					}
					None => by_method.push((method, 1, vec![role.name.clone()])),
				}
			}
		}
		for (method, count, names) in by_method {
			if count > 1 {
				collisions.push(RoleCollision {
					rule: rule.clone(),
					method,
					roles: names,
				});
			}
		}
	}
	if collisions.is_empty() {
		Ok(())
	} else {
		Err(LanguageError::RoleNameCollision(collisions))
	}
}

/// Rejects differently typed roles whose generated type-filtered selectors can
/// accept the same concrete child.
///
/// Repeated roles with the exact same target are handled by the existing ordinal
/// machinery. This check covers the unsafe case where two *different* target
/// types overlap through a category/member relationship (or through an
/// any-token/specific-token relationship), because those selectors maintain
/// independent ordinals and can both claim the same child.
pub(crate) fn check_role_selector_overlaps(
	roles: &[(String, Vec<Role>)],
	categories: &[(String, Vec<String>)],
) -> Result<(), LanguageError> {
	let category_members = categories
		.iter()
		.map(|(name, members)| (name.as_str(), members.as_slice()))
		.collect::<std::collections::HashMap<_, _>>();
	let mut overlaps = Vec::new();

	for (rule, rule_roles) in roles {
		for (first_index, first) in rule_roles.iter().enumerate() {
			for second in &rule_roles[first_index + 1..] {
				if first.target == second.target {
					continue;
				}

				let shared_kinds = shared_selector_kinds(&first.target, &second.target, &category_members);
				if !shared_kinds.is_empty() {
					overlaps.push(RoleSelectorOverlap {
						rule: rule.clone(),
						first_role: first.name.clone(),
						first_target: selector_name(&first.target),
						second_role: second.name.clone(),
						second_target: selector_name(&second.target),
						shared_kinds,
					});
				}
			}
		}
	}

	if overlaps.is_empty() {
		Ok(())
	} else {
		Err(LanguageError::RoleSelectorOverlap(overlaps))
	}
}

fn shared_selector_kinds(
	first: &RoleTarget,
	second: &RoleTarget,
	categories: &std::collections::HashMap<&str, &[String]>,
) -> Vec<String> {
	match (first, second) {
		(RoleTarget::Rule(first), RoleTarget::Rule(second)) => {
			let first = concrete_rule_kinds(first, categories);
			let second = concrete_rule_kinds(second, categories);
			first
				.into_iter()
				.filter(|kind| second.contains(kind))
				.map(str::to_owned)
				.collect()
		}
		(RoleTarget::AnyToken, RoleTarget::Terminal(kind))
		| (RoleTarget::Terminal(kind), RoleTarget::AnyToken) => {
			vec![format!("token `{kind}`")]
		}
		_ => Vec::new(),
	}
}

fn concrete_rule_kinds<'a>(
	target: &'a str,
	categories: &'a std::collections::HashMap<&str, &[String]>,
) -> Vec<&'a str> {
	categories.get(target).map_or_else(
		|| vec![target],
		|members| members.iter().map(String::as_str).collect(),
	)
}

fn selector_name(target: &RoleTarget) -> String {
	match target {
		RoleTarget::Rule(rule) => format!("rule `{rule}`"),
		RoleTarget::Terminal(terminal) => format!("token `{terminal}`"),
		RoleTarget::AnyToken => "any token".to_owned(),
	}
}

impl Language {
	/// The **categories** of the grammar: transparent rules whose role targets resolve
	/// to a *set* of concrete member kinds rather than one kind. Today these are the
	/// Pratt rules — a `pratt` rule emits its operator/atom nodes directly (no wrapper),
	/// so a role targeting it (an operand sub-expression) matches any of its members.
	///
	/// Returns `(category_name, member_rule_names)` — the atom's rule (if it is a rule)
	/// plus each operator's node rule, deduplicated in first-seen order. Drives the
	/// generated category enum (`Expr { Binary(Binary), … }`) and category-aware role
	/// resolution.
	pub fn categories(&self) -> Vec<(String, Vec<String>)> {
		compute_categories(self.rules())
	}
}

pub(crate) fn compute_categories(rules: &[Rule]) -> Vec<(String, Vec<String>)> {
	// First pass: each category's *direct* members (one level) — a Pratt rule's atom
	// + operator nodes, or a `category(...)` rule's alternatives.
	let mut raw: Vec<(String, Vec<String>)> = Vec::new();
	for rule in rules {
		let expression = rule.expression();
		let mut members: Vec<String> = Vec::new();
		match &*expression {
			Some(Expression::Pratt(pratt)) => {
				if let Expression::Rule(atom) = pratt.atom.as_ref() {
					members.push(atom.name().to_owned());
				}
				for op in &pratt.operators {
					let name = op.node.name().to_owned();
					if !members.contains(&name) {
						members.push(name);
					}
				}
			}
			Some(Expression::Category(items)) => {
				for item in items {
					if let Some(name) = category_member_nonterminal(item)
						&& !members.contains(&name)
					{
						members.push(name);
					}
				}
			}
			_ => continue,
		}
		raw.push((rule.name().to_owned(), members));
	}

	// Second pass: flatten members that are themselves categories down to concrete
	// kinds, so a category lists exactly the node kinds that can appear in its
	// position (e.g. `expression` inlines `primary`'s members). This keeps category
	// membership a single level for role resolution — no nested-category recursion.
	let raw_map: std::collections::HashMap<&str, &[String]> = raw
		.iter()
		.map(|(n, m)| (n.as_str(), m.as_slice()))
		.collect();
	raw
		.iter()
		.map(|(name, _)| {
			let mut concrete = Vec::new();
			let mut seen = std::collections::HashSet::new();
			flatten_members(name, &raw_map, &mut seen, &mut concrete);
			(name.clone(), concrete)
		})
		.collect()
}

/// Validate the same category-member shapes that [`compute_categories`] later
/// turns into generated AST variants. Keeping one classifier for both paths
/// prevents a parseable alternative from disappearing from typed metadata.
pub(crate) fn validate_categories(rules: &[Rule]) -> Result<(), LanguageError> {
	let mut invalid = Vec::new();

	for rule in rules {
		let expression = rule.expression();
		let Some(expression) = expression.as_ref() else {
			continue;
		};

		match expression {
			Expression::Category(items) => {
				for (member_index, item) in items.iter().enumerate() {
					if category_member_nonterminal(item).is_none() {
						invalid.push(CategoryMemberError {
							category: rule.name().to_owned(),
							member_index,
							shape: category_member_shape(item),
						});
					}
				}
			}
			other if contains_category(other) => {
				return Err(LanguageError::NestedCategory(rule.name().to_owned()));
			}
			_ => {}
		}
	}

	if invalid.is_empty() {
		Ok(())
	} else {
		Err(LanguageError::InvalidCategoryMembers(invalid))
	}
}

fn contains_category(expression: &Expression) -> bool {
	match expression {
		Expression::Category(_) => true,
		Expression::Named(_, _, inner)
		| Expression::Optional { inner, .. }
		| Expression::Repeat(inner) => contains_category(inner),
		Expression::Alternate(items) | Expression::Sequence(items) => {
			items.iter().any(contains_category)
		}
		Expression::Pratt(pratt) => contains_category(&pratt.atom),
		Expression::Terminal(_) | Expression::Rule(_) | Expression::NameSlot(_) => false,
	}
}

fn category_member_shape(expression: &Expression) -> CategoryMemberShape {
	match expression {
		Expression::Terminal(_) => CategoryMemberShape::Terminal,
		Expression::Rule(_) => unreachable!("rules are valid category members"),
		Expression::Named(_, _, _) => CategoryMemberShape::Named,
		Expression::Optional { .. } => CategoryMemberShape::Optional,
		Expression::Alternate(_) => CategoryMemberShape::Alternate,
		Expression::Sequence(_) => CategoryMemberShape::Sequence,
		Expression::Repeat(_) => CategoryMemberShape::Repeat,
		Expression::Pratt(_) => CategoryMemberShape::Pratt,
		Expression::Category(_) => CategoryMemberShape::Category,
		Expression::NameSlot(_) => CategoryMemberShape::NameSlot,
	}
}

/// A category member is either a bare non-terminal or a non-terminal fronted by
/// zero-width assertion guards. The assertions emit no node, so the concrete
/// member kind remains the final non-terminal's kind.
fn category_member_nonterminal(expression: &Expression) -> Option<String> {
	match expression {
		Expression::Rule(rule) => Some(rule.name().to_owned()),
		Expression::Sequence(parts) => guarded_member_nonterminal(parts),
		_ => None,
	}
}

/// A category member written as a sequence of zero-width assertion guards followed by a single
/// non-terminal — the only `Sequence` shape a category member may take (the guards emit no node,
/// so the member's kind is that lone non-terminal). Returns `None` for any other sequence.
fn guarded_member_nonterminal(parts: &[Expression]) -> Option<String> {
	let (member, guards) = parts.split_last()?;
	let Expression::Rule(member) = member else {
		return None;
	};
	guards
		.iter()
		.all(|guard| matches!(guard, Expression::Terminal(terminal) if terminal.is_assertion()))
		.then(|| member.name().to_owned())
}

/// Append `category`'s concrete (non-category) members to `out`, recursing through any
/// member that is itself a category. `seen` guards against cycles.
fn flatten_members(
	category: &str,
	raw_map: &std::collections::HashMap<&str, &[String]>,
	seen: &mut std::collections::HashSet<String>,
	out: &mut Vec<String>,
) {
	let Some(members) = raw_map.get(category) else {
		return;
	};
	for member in *members {
		if raw_map.contains_key(member.as_str()) {
			if seen.insert(member.clone()) {
				flatten_members(member, raw_map, seen, out);
			}
		} else if !out.contains(member) {
			out.push(member.clone());
		}
	}
}

/// Lower a builder `PrattRole` into a typed-AST [`Role`]. `category` is the Pratt
/// rule's name — the type an operand sub-expression points at (a category, resolved
/// to its concrete member kinds by the typed AST layer).
fn pratt_role(role: &PrattRole, category: &str) -> Role {
	// The built-in operand/token role names are already singular (`argument`, `index`);
	// a custom `Operands` role can still carry an explicit item name via `PrattRole.singular`.
	match &role.slot {
		RoleSlot::Operand => Role {
			name: role.name.clone(),
			target: RoleTarget::Rule(category.to_owned()),
			cardinality: Cardinality::One,
			singular: None,
		},
		RoleSlot::Operands => Role {
			name: role.name.clone(),
			target: RoleTarget::Rule(category.to_owned()),
			cardinality: Cardinality::Many,
			singular: role.singular.clone(),
		},
		RoleSlot::Token(terminal) => Role {
			name: role.name.clone(),
			target: RoleTarget::Terminal(terminal.name().to_owned()),
			cardinality: Cardinality::One,
			singular: None,
		},
		RoleSlot::OperatorToken => Role {
			name: role.name.clone(),
			target: RoleTarget::AnyToken,
			cardinality: Cardinality::One,
			singular: None,
		},
		RoleSlot::Rule(rule) => Role {
			name: role.name.clone(),
			target: RoleTarget::Rule(rule.name().to_owned()),
			cardinality: Cardinality::One,
			singular: None,
		},
	}
}

/// Merge captures sharing a name (e.g. the `first (sep rest)*` comma-list pattern,
/// where the same role appears once outside a repeat and once inside): the result is
/// `Many` if it occurs more than once or any occurrence was `Many`, else its single
/// cardinality. First-seen order is preserved.
fn merge(roles: Vec<Role>) -> Vec<Role> {
	let mut merged: Vec<Role> = Vec::new();
	for role in roles {
		if let Some(existing) = merged.iter_mut().find(|r| r.name == role.name) {
			existing.cardinality = Cardinality::Many;
			// Adopt an explicit item name from whichever occurrence carries it.
			if existing.singular.is_none() {
				existing.singular = role.singular;
			}
		} else {
			merged.push(role);
		}
	}
	merged
}

fn cardinality(in_opt: bool, in_repeat: bool) -> Cardinality {
	if in_repeat {
		Cardinality::Many
	} else if in_opt {
		Cardinality::Optional
	} else {
		Cardinality::One
	}
}

fn collect(expr: &Expression, in_opt: bool, in_repeat: bool, out: &mut Vec<Role>) {
	match expr {
		Expression::Named(name, singular, inner) => match inner.as_ref() {
			Expression::Terminal(t) | Expression::NameSlot(t) => out.push(Role {
				name: name.clone(),
				target: RoleTarget::Terminal(t.name().to_owned()),
				cardinality: cardinality(in_opt, in_repeat),
				singular: singular.clone(),
			}),
			Expression::Rule(r) => out.push(Role {
				name: name.clone(),
				target: RoleTarget::Rule(r.name().to_owned()),
				cardinality: cardinality(in_opt, in_repeat),
				singular: singular.clone(),
			}),
			// A capture around a compound expression: descend (the role name applies
			// to the group; nested captures are what we record).
			other => collect(other, in_opt, in_repeat, out),
		},
		Expression::Optional { inner, .. } => collect(inner, true, in_repeat, out),
		Expression::Repeat(inner) => collect(inner, in_opt, true, out),
		Expression::Sequence(items) | Expression::Alternate(items) => {
			for item in items {
				collect(item, in_opt, in_repeat, out);
			}
		}
		Expression::Terminal(_) | Expression::Rule(_) | Expression::NameSlot(_) => {}
		// A Pratt or category rule declares no roles of its own — its members are the
		// concrete kinds, each with its own roles. (Pratt operator-node roles are
		// synthesized separately in `roles()`.)
		Expression::Pratt(_) | Expression::Category(_) => {}
	}
}
