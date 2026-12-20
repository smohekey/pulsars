//! The runtime data for a **Pratt (precedence-climbing) expression rule**.
//!
//! A grammar rule can be declared as a `pratt` rule (in `pulsars-syntax-builder`)
//! instead of a normal production. The compiled table then carries a [`PrattSpec`]
//! for it, and the driver — on reaching that rule — runs a precedence-climbing loop
//! over this spec instead of table expansion, emitting a **flat** tree keyed by
//! operator (`binary`/`unary`/`call`/…) rather than one node per precedence tier.
//!
//! Binding-power convention (matklad, *Simple but Powerful Pratt Parsing*): an infix
//! operator carries `(left_bp, right_bp)` — `left < right` is left-associative,
//! `left > right` right-associative; the climb recurses with the right bp and stops
//! when the next operator's left bp is below the caller's minimum.

use crate::Predicate;

/// The operand (atom) an expression bottoms out at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrattAtom {
	/// A single terminal, placed directly as a leaf (e.g. a number literal).
	Terminal(usize),
	/// A non-terminal, parsed as a bounded subtree on the same driver (e.g. a
	/// `primary` rule covering identifiers, parenthesised expressions).
	Rule(usize),
}

/// A **prefix** operator (`op operand`): consulted when there's no left operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrattPrefix {
	/// The terminal id that triggers this operator.
	pub terminal: usize,
	/// Binding power its operand is parsed with.
	pub right_bp: u8,
	/// Rule id supplying the produced node's kind (e.g. `unary`).
	pub node_rule: usize,
	/// Canonical generated role IDs in operator slot order.
	pub roles: [u32; 2],
}

/// A **led** operator (one with a left operand already in hand): infix, postfix, or a
/// mixfix form with its own tail (ternary, index, call, member).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrattLed {
	/// The terminal id that triggers this operator.
	pub terminal: usize,
	/// Left binding power — gates whether the climb keeps consuming.
	pub left_bp: u8,
	/// Right binding power — the recursion floor for the operator's right operand
	/// (infix / the `alternate` of a ternary); ignored for forms with no right operand.
	pub right_bp: u8,
	/// Rule id supplying the produced node's kind (e.g. `binary`/`call`).
	pub node_rule: usize,
	/// What the operator's tail looks like.
	pub form: LedForm,
	/// An optional guard: when `Some`, the led applies only if the [`Predicate`] holds against
	/// the operator token. A break-restricted postfix (`a⏎++` is `a` then `++b`) is
	/// `Not(Break)`; adjacency-gated or break-*required* leds are other predicates. `None`
	/// means the led always applies.
	pub guard: Option<Predicate>,
	/// Canonical generated role IDs in operator slot order.
	pub roles: Vec<u32>,
}

/// The tail shape of a led operator — what (if anything) follows the trigger token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedForm {
	/// `lhs op rhs` — one right operand at `right_bp`.
	Infix,
	/// `lhs op` — no right operand.
	Postfix,
	/// `lhs op mid separator rhs` — the middle operand `mid` (parsed with pratt rule `mid`) at
	/// bp 0, then `separator`, then `rhs` at `right_bp`. `mid` may name a *different* pratt rule
	/// than the one this operator lives in, so the middle operand can be parsed under different
	/// rules than the outer operands when a grammar needs it.
	Ternary { separator: usize, mid: usize },
	/// `lhs [ inner ]` — one inner expression at bp 0, then `close`.
	Index { close: usize },
	/// `lhs [ inner? ]` — an *optional* inner expression, then `close`. Covers both an
	/// empty bracket tail (no inner) and an indexed tail (an inner expression) with one operator.
	OptionalIndex { close: usize },
	/// `lhs op <rule>` — the tail is a whole non-terminal parsed as a bounded subtree,
	/// *not* a sub-expression of the climb (e.g. a cast-like operator whose tail is drawn
	/// from a separate `type` rule).
	Tail { rule: usize },
	/// `lhs ( a , b , … )` — a `separator`-list of expressions at bp 0, then `close`.
	Call { separator: usize, close: usize },
	/// `lhs . name` — a single `name` token (e.g. an identifier).
	Member { name: usize },
	/// `lhs op <tail…> rhs` — after the trigger, consume the exact token sequence `tail`, then
	/// one right operand at `right_bp`. Reconstructs a multi-token operator from single tokens
	/// so each stays lexed on its own: e.g. a shift `>>` is `>` + tail `[>]`, and `>>=` is `>` +
	/// tail `[>, =]`, so a `>` is always one token and nested generics `Foo<Bar<T>>=x` split and
	/// close cleanly. An arbitrary sequence, not a fixed count-of-one-token-plus-trailing shape.
	InfixSeq { tail: Vec<usize> },
}

/// The full spec for one Pratt rule: its atom plus the prefix and led operator tables.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PrattSpec {
	/// The operand an expression bottoms out at.
	pub atom: Option<PrattAtom>,
	/// Prefix operators (`op operand`).
	pub prefix: Vec<PrattPrefix>,
	/// Led operators (infix/postfix/mixfix), consulted after a left operand is in hand.
	pub led: Vec<PrattLed>,
}

impl PrattSpec {
	/// The prefix operator triggered by terminal `t`, if any.
	pub fn prefix_of(&self, t: usize) -> Option<&PrattPrefix> {
		self.prefix.iter().find(|op| op.terminal == t)
	}

	/// The led operator triggered by terminal `t`, if any (the first, by spec order).
	pub fn led_of(&self, t: usize) -> Option<&PrattLed> {
		self.led.iter().find(|op| op.terminal == t)
	}

	/// Every led triggered by terminal `t` that binds at `min_bp`, **tightest first**.
	/// A terminal may carry more than one led (e.g. `<` is both a less-than operator and the
	/// start of a generic call `f<T>(x)`); the forking climb explores them in this
	/// order — higher `left_bp` is the more specific reading, tried first — and the
	/// replay selects among them by a recorded decision. Ties keep spec order (stable).
	pub fn led_candidates(&self, t: usize, min_bp: u8) -> Vec<&PrattLed> {
		let mut candidates: Vec<&PrattLed> = self
			.led
			.iter()
			.filter(|op| op.terminal == t && op.left_bp >= min_bp)
			.collect();
		candidates.sort_by_key(|op| ::core::cmp::Reverse(op.left_bp));
		candidates
	}
}
