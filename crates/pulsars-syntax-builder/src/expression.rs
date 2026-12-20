use crate::{
	terminal::{break_before, not},
	Guard, Rule, Terminal,
};

#[derive(Clone, Debug)]
pub enum Expression {
	Terminal(Terminal),
	Rule(Rule),
	/// A named capture: role name, an optional explicit singular for a `Many` role's
	/// collection mutators (see [`named_as`]), and the captured sub-expression.
	Named(String, Option<String>, Box<Expression>),
	/// An optional sub-expression (`inner | ε`). When `greedy`, the driver commits to `inner`
	/// wherever its first token is present, dropping the empty reading — a grammar-*declared*
	/// preference (see [`opt_greedy`]), not an engine heuristic. A plain [`opt`] is non-greedy: it
	/// forks both readings and lets the priority order decide, which can be super-linear on an
	/// ambiguous optional. Greediness is the author's call — it is decided from FIRST(`inner`)
	/// alone (a zero-width guard *inside* `inner` does not gate it), it applies to any optional so
	/// marked, and a committed `inner` that then fails to match has no ε fallback. See [`opt_greedy`]
	/// for the footgun this creates with guarded optionals.
	Optional {
		inner: Box<Expression>,
		greedy: bool,
	},
	Alternate(Vec<Expression>),
	Sequence(Vec<Expression>),
	Repeat(Box<Expression>),
	/// A **Pratt** (precedence-climbing) expression rule: an atom plus an operator
	/// table. Compiles to a `PrattSpec` in the table (not productions); the driver
	/// runs the climbing loop, producing a **flat** tree keyed by operator
	/// (`binary`/`unary`/…) rather than one node per precedence tier.
	Pratt(Pratt),
	/// A **category**: a transparent alternation over rule members (e.g. `statement`
	/// over `if-statement | while-statement | …`). Like a plain [`alt`] it compiles to
	/// one production per member, but the rule is *transparent* — it emits no wrapper
	/// node, so a `statement` in the tree *is* the concrete `if-statement` directly.
	/// The typed AST layer turns it into a genuine sum (`enum Statement { … }`), the
	/// statement analogue of what `pratt` does for expressions.
	Category(Vec<Expression>),
	/// A **name slot** for the identifier terminal (see [`name_slot`]): matches it, or a
	/// name-fallback keyword ([`Terminal::name_fallback`]) re-kinded to it, at this position.
	NameSlot(Terminal),
}

/// A Pratt expression: the operand it bottoms out at, plus its operators.
#[derive(Clone, Debug)]
pub struct Pratt {
	pub atom: Box<Expression>,
	pub operators: Vec<PrattOperator>,
}

/// One operator of a Pratt rule: the trigger terminal, the node rule it produces, its
/// position + binding power(s), and the roles its node exposes (operand sub-expressions
/// and meaningful tokens — the typed AST accessors).
#[derive(Clone, Debug)]
pub struct PrattOperator {
	pub terminal: Terminal,
	pub node: Rule,
	pub operator_position: OperatorPosition,
	/// Roles exposed by the produced node. Names and collection singulars are
	/// customizable; [`Language::compile`](crate::Language::compile) resolves
	/// distinct slots independent of vector order and rejects missing, duplicate,
	/// or form-incompatible slots as a [`LanguageError`](crate::LanguageError).
	pub roles: Vec<PrattRole>,
}

/// A role a Pratt operator's node exposes.
#[derive(Clone, Debug)]
pub struct PrattRole {
	pub name: String,
	pub slot: RoleSlot,
	/// An explicit singular for an [`Operands`](RoleSlot::Operands) role's collection
	/// mutators (`push_<item>` etc.), the Pratt analogue of [`named_as`]. `None` derives
	/// it from `name` by heuristic singularization. Ignored for non-`Operands` slots.
	pub singular: Option<String>,
}

/// What a Pratt-node role resolves to.
#[derive(Clone, Debug)]
pub enum RoleSlot {
	/// A single operand sub-expression (targets the Pratt rule's category).
	Operand,
	/// Zero or more operand sub-expressions (e.g. call arguments).
	Operands,
	/// A specific token (e.g. a member-access name).
	Token(Terminal),
	/// The operator token itself, whatever kind it is (e.g. `+` vs `*` for `binary`).
	/// Resolves to the node's sole token child — the punctuator/keyword that fixed the
	/// node's kind — so `a + b` and `a * b` are distinguishable past their shared kind.
	OperatorToken,
	/// A specific rule (e.g. the `type` tail of an `as` operator) — distinct from
	/// [`Operand`](Self::Operand), which targets the Pratt rule's own category.
	Rule(Rule),
}

fn operand(name: &str) -> PrattRole {
	PrattRole {
		name: name.to_owned(),
		slot: RoleSlot::Operand,
		singular: None,
	}
}

fn operator_token() -> PrattRole {
	PrattRole {
		name: "operator".to_owned(),
		slot: RoleSlot::OperatorToken,
		singular: None,
	}
}

/// An operator's position and binding power(s). Binding-power convention (matklad):
/// an infix op's `left < right` is left-associative, `left > right` right-assoc.
#[derive(Clone, Debug)]
pub enum OperatorPosition {
	/// `op operand` — binds its operand with `right_bp`.
	Prefix { right_bp: u8 },
	/// `lhs op rhs` — `left_bp` gates continuation, `right_bp` is the recursion floor.
	Infix { left_bp: u8, right_bp: u8 },
	/// `lhs op` — no right operand; `left_bp` gates continuation. `guard`, when set, is a
	/// predicate over the operator token the led must satisfy to apply (e.g. `Not(Break)` for a
	/// break-restricted postfix, so `a⏎++b` is `a` then `++b`).
	Postfix { left_bp: u8, guard: Option<Guard> },
	/// `lhs op mid separator rhs` — `separator` is the second operator (the `:` in `?:`).
	/// `mid` is the pratt rule for the middle operand, which may be a *different* rule than the
	/// one this operator lives in, so a grammar can parse the middle operand under different
	/// rules than the outer operands where that matters.
	Ternary {
		left_bp: u8,
		right_bp: u8,
		separator: Terminal,
		mid: Rule,
	},
	/// `lhs [ inner ]`.
	Index { left_bp: u8, close: Terminal },
	/// `lhs op [ inner? ]` — like `Index`, but the inner expression is optional.
	OptionalIndex { left_bp: u8, close: Terminal },
	/// `lhs op <rule>` — the tail is a whole rule, not a sub-expression (e.g. a cast-like
	/// operator whose tail is drawn from a separate `type` rule).
	TailRule { left_bp: u8, rule: Rule },
	/// `lhs ( a , b , … )`.
	Call {
		left_bp: u8,
		separator: Terminal,
		close: Terminal,
	},
	/// `lhs . name`.
	Member { left_bp: u8, name: Terminal },
	/// `lhs op <tail…> rhs` — a multi-token operator rebuilt from single tokens: the trigger,
	/// then the exact `tail` sequence, then the right operand. Keeps each piece its own token
	/// (a shift `>>` is `>` + `[>]`; `>>=` is `>` + `[>, =]`) so runs like `Foo<Bar<T>>=x` split
	/// cleanly. Left-assoc if `left_bp < right_bp`.
	InfixSeq {
		left_bp: u8,
		right_bp: u8,
		tail: Vec<Terminal>,
	},
}

/// A Pratt expression rule: parse `atom` as the operand, with `operators` driving
/// precedence climbing. Use it as a rule's body (`rule("expr", |_| pratt(&primary(), [...]))`);
/// the rule is transparent (the produced nodes are the operators', flat).
pub fn pratt(
	atom: impl Into<Expression>,
	operators: impl IntoIterator<Item = PrattOperator>,
) -> Expression {
	Expression::Pratt(Pratt {
		atom: Box::new(atom.into()),
		operators: operators.into_iter().collect(),
	})
}

/// A prefix operator `op operand` producing a `node` node (role `operand`), binding
/// its operand at `right_bp`.
pub fn prefix(op: &Terminal, node: &Rule, right_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Prefix { right_bp },
		roles: vec![operator_token(), operand("operand")],
	}
}

/// An infix operator `lhs op rhs` producing a `node` node (roles `lhs`, `rhs`).
/// `left_bp < right_bp` is left-associative; `left_bp > right_bp` right-associative.
pub fn infix(op: &Terminal, node: &Rule, left_bp: u8, right_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Infix { left_bp, right_bp },
		roles: vec![operand("lhs"), operator_token(), operand("rhs")],
	}
}

/// An infix operator whose symbol is `count + 1` copies of `op`: with `op` = `>`, a count
/// of 1 gives `>>` and a count of 2 gives `>>>`. Keeps `op` always a single token so
/// adjacent runs (nested generics `Foo<Bar<T>>`) split naturally — the multi-token reading
/// is rebuilt here from the repeats, picked over comparison by led-forking. Roles `lhs`, `rhs`.
pub fn infix_rep(
	op: &Terminal,
	count: u8,
	node: &Rule,
	left_bp: u8,
	right_bp: u8,
) -> PrattOperator {
	let tail: Vec<&Terminal> = std::iter::repeat_n(op, count as usize).collect();
	infix_seq(op, &tail, node, left_bp, right_bp)
}

/// Like [`infix_rep`], but the operator's symbol is `count + 1` copies of `op` followed
/// by a differing `trailing` token — the `>`-prefixed compound operators `>=` (count 0),
/// `>>=` (count 1), `>>>=` (count 2). Keeping `>` a single token means `>=` is never
/// lexed atomically, so a generic close `Foo<Bar<T>>=x` is not lexed as `>=`. Roles
/// `lhs`, `rhs`.
pub fn infix_rep_trailing(
	op: &Terminal,
	count: u8,
	trailing: &Terminal,
	node: &Rule,
	left_bp: u8,
	right_bp: u8,
) -> PrattOperator {
	let mut tail: Vec<&Terminal> = std::iter::repeat_n(op, count as usize).collect();
	tail.push(trailing);
	infix_seq(op, &tail, node, left_bp, right_bp)
}

/// An infix operator whose symbol is the trigger `op` followed by the exact token sequence
/// `tail` (e.g. `op` `>`, `tail` `[>]` for a shift `>>`; `tail` `[>, =]` for `>>=`). Each piece
/// stays a single token, so overlapping runs like `Foo<Bar<T>>=x` split and close cleanly. The
/// general form behind [`infix_rep`] / [`infix_rep_trailing`]. Roles `lhs`, `rhs`.
pub fn infix_seq(
	op: &Terminal,
	tail: &[&Terminal],
	node: &Rule,
	left_bp: u8,
	right_bp: u8,
) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::InfixSeq {
			left_bp,
			right_bp,
			tail: tail.iter().map(|t| (*t).clone()).collect(),
		},
		roles: vec![operand("lhs"), operand("rhs")],
	}
}

/// A postfix operator `lhs op` producing a `node` node (role `operand`), continuing
/// while it binds at least `left_bp`.
pub fn postfix(op: &Terminal, node: &Rule, left_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Postfix {
			left_bp,
			guard: None,
		},
		roles: vec![operand("operand"), operator_token()],
	}
}

/// A **guarded** postfix operator: like [`postfix`], but it applies only when `guard` holds
/// against the operator token — an adjacency-gated, break-required, or break-restricted led.
pub fn postfix_guarded(op: &Terminal, node: &Rule, left_bp: u8, guard: Guard) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Postfix {
			left_bp,
			guard: Some(guard),
		},
		roles: vec![operand("operand"), operator_token()],
	}
}

/// A **break-restricted** postfix operator: it only applies when no breaking trivia precedes
/// the operator, so `a⏎++b` is `a` then `++b` rather than `a++` then `b`. A convenience for
/// [`postfix_guarded`] with `not(break_before())`.
pub fn postfix_no_break(op: &Terminal, node: &Rule, left_bp: u8) -> PrattOperator {
	postfix_guarded(op, node, left_bp, not(break_before()))
}

/// A ternary operator `lhs op mid sep rhs` (e.g. `?:`) producing a `node` node
/// (roles `condition`, `consequent`, `alternate`). Right-associative when
/// `left_bp > right_bp`. `mid` is the pratt rule for the middle operand (the consequent) —
/// often the same rule, but distinct for `[+In]` consequents (see [`OperatorPosition::Ternary`]).
pub fn ternary(
	op: &Terminal,
	separator: &Terminal,
	node: &Rule,
	mid: &Rule,
	left_bp: u8,
	right_bp: u8,
) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Ternary {
			left_bp,
			right_bp,
			separator: separator.clone(),
			mid: mid.clone(),
		},
		roles: vec![
			operand("condition"),
			operand("consequent"),
			operand("alternate"),
		],
	}
}

/// An index operator `lhs op inner close` (e.g. `[ … ]`) producing a `node` node
/// (roles `object`, `index`).
pub fn index(op: &Terminal, close: &Terminal, node: &Rule, left_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Index {
			left_bp,
			close: close.clone(),
		},
		roles: vec![operand("object"), operand("index")],
	}
}

/// An optional-index operator `lhs op inner? close` (e.g. `[ … ]` with an optional inner)
/// producing a `node` node (roles `element`, `index` — the optional inner). Covers both an
/// empty bracket tail (no inner) and an indexed tail (an inner expression) with a single
/// operator.
pub fn optional_index(op: &Terminal, close: &Terminal, node: &Rule, left_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::OptionalIndex {
			left_bp,
			close: close.clone(),
		},
		roles: vec![
			operand("element"),
			PrattRole {
				name: "index".to_owned(),
				slot: RoleSlot::Operands,
				singular: None,
			},
		],
	}
}

/// A cast operator `lhs op <type-rule>` (e.g. `expr as Type`) producing a `node` node
/// (roles `expression` — the operand — and `type` — the tail rule). The tail is a whole
/// rule parsed as a subtree, not a sub-expression of the climb.
pub fn cast(op: &Terminal, type_rule: &Rule, node: &Rule, left_bp: u8) -> PrattOperator {
	tail_led(op, type_rule, node, left_bp, "expression", "type")
}

/// A led `lhs op <rule>` whose tail is a whole rule parsed as a subtree, with explicit
/// role names for the operand and the tail. The general form behind [`cast`]; also used
/// for optional-chaining `?.[e]` / `?.(args)`, where the trigger is `?.` and the tail
/// supplies the bracketed index / argument list.
pub fn tail_led(
	op: &Terminal,
	tail_rule: &Rule,
	node: &Rule,
	left_bp: u8,
	operand_role: &str,
	tail_role: &str,
) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::TailRule {
			left_bp,
			rule: tail_rule.clone(),
		},
		roles: vec![
			operand(operand_role),
			PrattRole {
				name: tail_role.to_owned(),
				slot: RoleSlot::Rule(tail_rule.clone()),
				singular: None,
			},
		],
	}
}

/// A call operator `lhs op (a sep b …) close` (e.g. `( … )`) producing a `node` node
/// (roles `callee`, `argument` — many).
pub fn call(
	op: &Terminal,
	separator: &Terminal,
	close: &Terminal,
	node: &Rule,
	left_bp: u8,
) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Call {
			left_bp,
			separator: separator.clone(),
			close: close.clone(),
		},
		roles: vec![
			operand("callee"),
			PrattRole {
				name: "argument".to_owned(),
				slot: RoleSlot::Operands,
				singular: None,
			},
		],
	}
}

/// A member operator `lhs op name` (e.g. `.`) producing a `node` node (roles
/// `object`, `property` — the name token).
pub fn member(op: &Terminal, name: &Terminal, node: &Rule, left_bp: u8) -> PrattOperator {
	PrattOperator {
		terminal: op.clone(),
		node: node.clone(),
		operator_position: OperatorPosition::Member {
			left_bp,
			name: name.clone(),
		},
		roles: vec![
			operand("object"),
			PrattRole {
				name: "property".to_owned(),
				slot: RoleSlot::Token(name.clone()),
				singular: None,
			},
		],
	}
}

pub trait Expressions {
	fn to_vec(self) -> Vec<Expression>;
}

impl<T: Into<Expression>, const N: usize> Expressions for [T; N] {
	fn to_vec(self) -> Vec<Expression> {
		self.into_iter().map(Into::into).collect()
	}
}

/// A runtime-built list of alternatives — for member sets assembled conditionally
/// (e.g. a dialect-gated `category`/`alt` whose arms depend on a flag).
impl<T: Into<Expression>> Expressions for Vec<T> {
	fn to_vec(self) -> Vec<Expression> {
		self.into_iter().map(Into::into).collect()
	}
}

#[impl_trait_for_tuples::impl_for_tuples(32)]
#[tuple_types_custom_trait_bound(Into<Expression>)]
impl Expressions for Tuple {
	// The pushes are generated by `for_tuples!`, one per tuple element, so there is no
	// literal element list for `vec![]` to hold.
	#[allow(clippy::vec_init_then_push)]
	fn to_vec(self) -> Vec<Expression> {
		let mut v = Vec::new();
		for_tuples!(#(v.push(Tuple.into());)*);
		v
	}
}

/// A **sequence**: match each sub-expression in order. The basic way to concatenate
/// grammar elements — `seq((a, b, c))` matches `a`, then `b`, then `c`. Takes a tuple
/// (or slice) of anything convertible to an [`Expression`]: terminals, rules, or other
/// combinators.
pub fn seq(values: impl Expressions) -> Expression {
	Expression::Sequence(values.to_vec())
}

/// A **choice**: match whichever single alternative applies. Under one token of
/// lookahead the parser picks an arm directly (an LL(1) grammar); where two arms can
/// begin with the same token, the forking front-end explores both and keeps the reading
/// that succeeds. Unlike [`category`] it produces no typed sum — the enclosing rule
/// supplies the node.
pub fn alt(values: impl Expressions) -> Expression {
	Expression::Alternate(values.to_vec())
}

/// A **category** rule body: a transparent alternation over its rule members. Parses
/// exactly like [`alt`], but produces no wrapper node — the chosen member appears in
/// the tree directly — and generates a typed sum (`enum`/`variant`) over the members.
/// Members must be rules (non-terminals); a member that is itself a category is
/// flattened into this one's concrete members.
pub fn category(values: impl Expressions) -> Expression {
	Expression::Category(values.to_vec())
}

/// A **non-greedy** optional: `v` or nothing, forking both readings so the priority order picks the
/// winner. On an *ambiguous* optional (its token also starts what follows) this leaves a losing fork
/// alive at every occurrence — correct, but potentially super-linear. Use [`opt_greedy`] there.
pub fn opt(v: impl Into<Expression>) -> Expression {
	Expression::Optional {
		inner: Box::new(v.into()),
		greedy: false,
	}
}

/// A **greedy** optional: `v` or nothing, but wherever `v`'s first token is present the driver
/// commits to `v` and does *not* also try the empty reading. This is the grammar-declared form of
/// the fork prune — the engine applies it purely from FIRST, with no language-specific knowledge.
///
/// The commitment is the author's, and it is unconditional once FIRST matches:
/// - it fires for any `v` — multi-token, contextual keyword, or guarded;
/// - the decision uses **FIRST(`v`) alone**. A zero-width guard *inside* `v` — an
///   [`adjacent`](crate::adjacent), a break guard, a negative lookahead — does **not** gate it,
///   because FIRST sees straight through the guard to the token beyond it;
/// - once committed there is **no ε fallback**: if `v` then fails to match — including a guard
///   inside it failing — the reading dies rather than falling back to nothing.
///
/// **Footgun:** do not make an optional greedy when a guard *inside* it is what chooses between
/// taking `v` and skipping it. For example, `opt_greedy(seq(adjacent, tuple))` used to tell
/// `Name[T]` (generic application) from `Name [t]` (a word then a separate tuple) is a bug: greedy
/// commits on the `[` regardless of adjacency, so `Name [t]` dies with no fallback. Keep that a
/// plain [`opt`] and let the fork plus the guard pick the reading.
pub fn opt_greedy(v: impl Into<Expression>) -> Expression {
	Expression::Optional {
		inner: Box::new(v.into()),
		greedy: true,
	}
}

/// A **name slot** for identifier terminal `ident`: this position matches `ident`, or any
/// keyword marked [`name_fallback(ident)`](Terminal::name_fallback) re-kinded to it. Lets a
/// grammar accept a reserved word as a name at a *declared* position (`obj . name_slot(ident)`,
/// an object key, an import specifier) without the global acceptance of a contextual keyword —
/// the generalization of the fallback that used to be fixed to the Pratt member led.
pub fn name_slot(ident: &Terminal) -> Expression {
	Expression::NameSlot(ident.clone())
}

/// **Zero or more** (`inner*`): match `inner` as many times as it applies, then stop.
/// Compiles to a synthetic right-recursive rule (`S = inner S | ε`), so matching nothing
/// is valid. Use [`repeat1`] when at least one occurrence is required.
pub fn repeat(v: impl Into<Expression>) -> Expression {
	Expression::Repeat(Box::new(v.into()))
}

/// **One or more** (`inner+`): one mandatory `inner` followed by a [`repeat`] of it.
/// Fails if `inner` does not match at least once.
pub fn repeat1(v: impl Into<Expression>) -> Expression {
	let v = v.into();

	seq((v.clone(), repeat(v)))
}

/// Capture a sub-expression under a role `name`, driving the generated AST accessor.
/// For a `Many` role, the collection mutators (`push_`/`insert_`/`remove_`) use the
/// heuristic singular of `name`; use [`named_as`] to state the singular explicitly.
pub fn named(name: impl Into<String>, expression: impl Into<Expression>) -> Expression {
	Expression::Named(name.into(), None, Box::new(expression.into()))
}

/// Like [`named`], but with an explicit `singular` for a `Many` role's collection
/// mutators — `named_as("axes", "axis", &axis)` yields the read accessor `axes()`
/// and mutators `push_axis`/`insert_axis`/`remove_axis`, sidestepping heuristic
/// singularization (which would mangle `axis`, `basis`, `lens`, …). `singular` is
/// ignored for non-`Many` roles.
pub fn named_as(
	name: impl Into<String>,
	singular: impl Into<String>,
	expression: impl Into<Expression>,
) -> Expression {
	Expression::Named(
		name.into(),
		Some(singular.into()),
		Box::new(expression.into()),
	)
}
