use thiserror::Error;

use crate::{LedForm, PrattSpec, Symbol};

/// Sentinel `lex_mode` value marking a rule that **inherits** its caller's lexer mode
/// rather than pinning one. Resolved to the active mode by
/// [`ParseTable::lex_mode_or`]. (A grammar can't have this many real modes.)
pub const INHERIT_MODE: usize = usize::MAX;

// ═══════════════════════════════════════════════════════════════════════════
// Public types
// ═══════════════════════════════════════════════════════════════════════════

/// An event produced by the push-down automaton during a parse.
///
/// Events form a tree when replayed: each [`Event::Open`] / [`Event::OpenError`]
/// is paired with a subsequent [`Event::Close`], nesting correctly.
/// [`Event::Advance`] consumes one terminal from the input stream — *every*
/// input terminal is consumed by exactly one `Advance` (inside a normal node or
/// inside an error node), so the event stream is lossless.  [`Event::Diagnostic`]
/// carries a human-readable message out of band; it has no tree structure and
/// the converter resolves it to a source range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	/// Begin a syntax node for the rule at the given index.
	Open(usize),
	/// A zero-width marker recording the start of a precedence-climb level (a `pratt` rule
	/// activation) at the current output position. Pushed onto a replay-local marker stack;
	/// [`MarkerEnd`](Self::MarkerEnd) pops it. Records *where this level began* without an
	/// absolute event index, so the forking driver's per-reading event logs stay mergeable
	/// even when the absolute output position differs (the GSS shares climb activations
	/// across readings). Emits no tree structure.
	Marker,
	/// Retroactively begin a `rule` node enclosing everything since the most recent open
	/// [`Marker`](Self::Marker) — the precedence climb's left-associative wrap, resolved on
	/// replay to an [`Open`] at the marked position. Does not pop the marker (a level wraps
	/// repeatedly as it loops left-associatively). Paired with a following [`Close`](Self::Close).
	OpenAtMarker(usize),
	/// End the current precedence-climb level: pop the most recent [`Marker`](Self::Marker).
	/// Emits no tree structure.
	MarkerEnd,
	/// Begin a structural error node wrapping skipped / unexpected tokens.
	OpenError,
	/// Begin a grammar-named role at the current significant-token boundary.
	RoleStart(u32),
	/// End a grammar-named role at the current significant-token boundary.
	RoleEnd(u32),
	/// End the most recently opened node (rule or error).
	Close,
	/// Consume the current input terminal into the current node. `mode` is the lexer mode
	/// the token was matched in (so a replay re-lexes it identically); `rekind`, when set,
	/// re-tags a contextual keyword accepted via its identifier fallback (`const from = 1`).
	Advance { mode: usize, rekind: Option<usize> },
	/// Out-of-band diagnostic message at the current position.
	Diagnostic(String),
}

/// How a run of trivia between two significant tokens is divided between the node that
/// ends before it (trailing) and the node that starts after it (leading).
///
/// The direction decides only where a *breakless* run goes. A break — a trivia kind the
/// grammar tagged [`breaking`](crate::TokenKind::is_breaking); the engine has no notion of its
/// own — divides a run wherever it falls: everything up to and including the breaking token
/// trails the preceding node, the rest leads the following one, in either direction. A grammar
/// with no breaking kind therefore never divides a run.
///
/// | policy | `foo⏎\ttwo`, no breaking kind | `foo⏎\ttwo`, `⏎` breaking | `foo /*c*/ two` |
/// |---|---|---|---|
/// | `Leading`  | all leads `two`  | `⏎` trails, `\t` leads | all leads `two`  |
/// | `Trailing` | all trails `foo` | `⏎` trails, `\t` leads | all trails `foo` |
///
/// Only observable at a node boundary: within a node every policy places the same tokens
/// in the same order, so the source always round-trips byte for byte. What changes is
/// which node *owns* a line break or a comment — what a formatter or a
/// comment-attachment pass needs to know.
///
/// Per-grammar config, held in the [`ParseTable`] (and serialized with it) rather than on
/// the `Language` trait, so a grammar chooses it without changing the language's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriviaPolicy {
	/// A breakless run attaches as *leading* to the following node, so a node owns nothing
	/// after its last significant token.
	Leading,
	/// A breakless run attaches as *trailing* to the preceding node — so a same-line comment
	/// stays with what it follows.
	Trailing,
}

impl Default for TriviaPolicy {
	/// [`Leading`](Self::Leading): a node owns nothing past its last token, the least
	/// surprising thing for a grammar that has not thought about trivia ownership.
	fn default() -> Self {
		TriviaPolicy::Leading
	}
}

impl TriviaPolicy {
	/// The direction: `0` = [`Leading`](Self::Leading), `1` = [`Trailing`](Self::Trailing).
	fn tag(self) -> u8 {
		match self {
			TriviaPolicy::Leading => 0,
			TriviaPolicy::Trailing => 1,
		}
	}

	fn from_tag(tag: u8) -> Result<Self, DeserializeError> {
		match tag {
			0 => Ok(TriviaPolicy::Leading),
			1 => Ok(TriviaPolicy::Trailing),
			value => Err(DeserializeError::InvalidTag {
				field: "TriviaPolicy",
				value,
			}),
		}
	}
}

/// A composable predicate over the lookahead, evaluated at a zero-width guard point. It is the
/// engine's single, general shape for a grammar's break guard, negative lookahead, adjacency
/// guard, and multi-token lookahead — the engine holds no fixed notion of what any of those mean
/// beyond three primitives (a breaking trivia token in the gap, an empty gap, the token N ahead
/// being in a set) combined with the usual boolean operators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Predicate {
	/// A breaking trivia token precedes the lookahead — the grammar's notion of a break.
	Break,
	/// The gap before the lookahead is empty: the previous token and the lookahead touch.
	Adjacent,
	/// The significant token `offset` positions ahead (0 is the current lookahead) is one of
	/// `set` — a sorted, deduplicated set of terminal ids.
	TokenIn { offset: usize, set: Vec<usize> },
	/// Negation.
	Not(Box<Predicate>),
	/// Holds when *every* member holds (vacuously true when empty).
	All(Vec<Predicate>),
	/// Holds when *any* member holds (vacuously false when empty).
	Any(Vec<Predicate>),
}

impl Predicate {
	fn write(&self, w: &mut Writer) {
		match self {
			Predicate::Break => w.u8(0),
			Predicate::Adjacent => w.u8(1),
			Predicate::TokenIn { offset, set } => {
				w.u8(2);
				w.usize(*offset);
				w.usize(set.len());
				for &id in set {
					w.usize(id);
				}
			}
			Predicate::Not(inner) => {
				w.u8(3);
				inner.write(w);
			}
			Predicate::All(members) => {
				w.u8(4);
				w.usize(members.len());
				for member in members {
					member.write(w);
				}
			}
			Predicate::Any(members) => {
				w.u8(5);
				w.usize(members.len());
				for member in members {
					member.write(w);
				}
			}
		}
	}

	fn read(r: &mut Reader) -> Result<Self, DeserializeError> {
		let tag = r.u8()?;
		Ok(match tag {
			0 => Predicate::Break,
			1 => Predicate::Adjacent,
			2 => {
				let offset = r.usize()?;
				let len = r.usize()?;
				let mut set = Vec::with_capacity(len);
				for _ in 0..len {
					set.push(r.usize()?);
				}
				Predicate::TokenIn { offset, set }
			}
			3 => Predicate::Not(Box::new(Predicate::read(r)?)),
			4 | 5 => {
				let len = r.usize()?;
				let mut members = Vec::with_capacity(len);
				for _ in 0..len {
					members.push(Predicate::read(r)?);
				}
				if tag == 4 {
					Predicate::All(members)
				} else {
					Predicate::Any(members)
				}
			}
			value => {
				return Err(DeserializeError::InvalidTag {
					field: "Predicate",
					value,
				});
			}
		})
	}
}

/// An LL(1) parse table built from a [`Language`](crate::Language).
///
/// Build one with [`Language::compile`](crate::Language::compile), then drive
/// the resilient push-down automaton with [`parse`](crate::parse).
pub struct ParseTable {
	/// Number of concrete terminals (not counting the synthetic EOF).
	pub terminal_count: usize,
	/// Total number of rules (original + synthetic rules created for `Repeat`).
	pub rule_count: usize,
	/// Display names for every rule, indexed by rule id.
	pub rule_names: Vec<String>,
	/// Display names for every terminal, indexed by terminal id.
	pub terminal_names: Vec<String>,
	/// The flat productions table.
	/// `entries[rule_id * (terminal_count + 1) + slot]` = index into
	/// `productions`, or `None` when no production applies.
	/// `slot == terminal_count` is the EOF sentinel.
	entries: Vec<Option<usize>>,
	/// All productions; each is a (possibly empty) flat sequence of symbols.
	productions: Vec<Vec<Symbol>>,
	/// Conflict cells: `(cell_index, production indices)` for every cell that an
	/// LL(1) table would reject — i.e. where more than one production is viable on
	/// the same lookahead. Sorted by `cell_index`. **Empty for an LL(1) grammar**;
	/// populated only when a grammar is compiled *allowing* conflicts (for the
	/// forking parser). The single-production `entries` above still holds the
	/// first-listed production of each such cell, so the deterministic driver stays
	/// well-defined.
	conflicts: Vec<(usize, Vec<usize>)>,
	/// `follow_sets[rule_id]` – sorted terminal slots that can follow the rule.
	/// Retained for diagnostics / future use; recovery is now stack-driven.
	follow_sets: Vec<Vec<usize>>,
	/// `recovery_sets[rule_id]` – sorted terminal ids explicitly annotated as
	/// recovery anchors for the rule (via `NonTerminal::recover_on`).  These act
	/// as strong sync points anywhere inside the rule or its descendants.
	recovery_sets: Vec<Vec<usize>>,
	/// `terminal_contextual[terminal_id]` – for a **contextual keyword**, the
	/// fallback (identifier) terminal id; else `usize::MAX`. The token lexes as the
	/// keyword but the parser also accepts it where the fallback is expected, so
	/// `from`/`type`/… work as identifiers too (`const from = 1`).
	terminal_contextual: Vec<usize>,
	/// `terminal_member_contextual[terminal_id]` – for a **member-name keyword**
	/// (`obj.class`, `promise.catch`), the fallback (identifier) terminal id it
	/// re-kinds to; else `usize::MAX`. Consulted **only** by the Pratt member led, so a
	/// reserved word is accepted as a property name after `.` without becoming an
	/// identifier at statement/atom position (which `terminal_contextual` would do).
	terminal_member_contextual: Vec<usize>,
	/// `terminal_predicate[terminal_id]` – `Some(predicate)` for a zero-width assertion
	/// terminal, `None` for a lexed one. It is never lexed; on the parser stack it matches no
	/// bytes and its reading survives only when the [`Predicate`] holds at that point. One
	/// general shape for every guard — break, negative lookahead, adjacency, multi-token.
	terminal_predicate: Vec<Option<Predicate>>,
	/// `rule_transparent[rule_id]` – whether the rule produces no node of its
	/// own; its children inline into the parent. True for the synthetic rules
	/// introduced when normalizing `Repeat`, so the tree isn't littered with
	/// implementation-detail wrappers.
	rule_transparent: Vec<bool>,
	/// `rule_greedy[rule_id]` – whether a `__opt_*` rule was declared greedy ([`opt_greedy`] in the
	/// builder). The driver drops the empty (ε) reading of such a rule wherever the non-empty
	/// production's first token is present, committing to it. False for every non-greedy optional
	/// and every non-optional rule — the engine applies the preference only where the grammar
	/// declared it, with no language-specific heuristic of its own.
	rule_greedy: Vec<bool>,
	/// `role_capture[rule_id]` – an internal transparent epsilon rule that marks the
	/// first actually reached capture for the given grammar role. Ordinary rules
	/// and other synthetics contain `None`.
	role_capture: Vec<Option<u32>>,
	/// Canonical generated roles owned by each concrete rule. Replay uses this to
	/// seed exactly one boundary per role and syntax-node occurrence before more
	/// precise grammar or Pratt capture events refine it.
	rule_roles: Vec<Vec<u32>>,
	/// Derived once from `rule_roles`; not serialized because the layouts are the
	/// source of truth. Replay uses it to avoid owner-sidecar bookkeeping for
	/// grammars that cannot produce role boundaries.
	has_role_boundaries: bool,
	/// `lex_mode[rule_id]` – the lexer mode in which the rule's lookahead is
	/// lexed (0 is the default mode). The PDA pushes it on entering the rule and
	/// pops on leaving, so the active mode shadows the parse stack.
	lex_mode: Vec<usize>,
	/// Number of distinct lexer modes (1 for a single-mode language).
	mode_count: usize,
	/// How trivia attaches to adjacent tokens.
	trivia_policy: TriviaPolicy,
	/// Rule id of the start symbol (always 0 — the language root).
	start: usize,
	/// `pratt_specs[rule_id]` – `Some` when the rule is a **Pratt** (precedence-
	/// climbing) expression rule: the driver runs the climbing loop over the spec
	/// instead of table expansion, producing a flat operator-keyed tree. `None` (the
	/// default) for ordinary rules. Empty/all-`None` for grammars with no pratt rule.
	pratt_specs: Vec<Option<PrattSpec>>,
}

// Sentinel used internally to represent end-of-file.
const EOF_ID: usize = usize::MAX;

impl ParseTable {
	/// Construct a parse table from already-compiled parts.
	///
	/// Normally called by `pulsars-syntax-builder`; the start symbol is rule 0.
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		terminal_count: usize,
		rule_count: usize,
		rule_names: Vec<String>,
		terminal_names: Vec<String>,
		entries: Vec<Option<usize>>,
		productions: Vec<Vec<Symbol>>,
		conflicts: Vec<(usize, Vec<usize>)>,
		follow_sets: Vec<Vec<usize>>,
		recovery_sets: Vec<Vec<usize>>,
		rule_transparent: Vec<bool>,
		rule_greedy: Vec<bool>,
		lex_mode: Vec<usize>,
		mode_count: usize,
		trivia_policy: TriviaPolicy,
		terminal_contextual: Vec<usize>,
		terminal_member_contextual: Vec<usize>,
		terminal_predicate: Vec<Option<Predicate>>,
	) -> Self {
		Self {
			terminal_count,
			rule_count,
			rule_names,
			terminal_names,
			entries,
			productions,
			conflicts,
			follow_sets,
			recovery_sets,
			terminal_contextual,
			terminal_member_contextual,
			terminal_predicate,
			rule_transparent,
			rule_greedy,
			role_capture: vec![None; rule_count],
			rule_roles: vec![Vec::new(); rule_count],
			has_role_boundaries: false,
			pratt_specs: vec![None; rule_count],
			lex_mode,
			mode_count,
			trivia_policy,
			start: 0,
		}
	}

	/// The fallback (identifier) terminal id for a contextual keyword `terminal`, or
	/// `None` if it is not a contextual keyword. A token of a contextual-keyword kind
	/// also satisfies an expectation of its fallback terminal.
	pub fn contextual_fallback(&self, terminal: usize) -> Option<usize> {
		match self.terminal_contextual.get(terminal).copied() {
			Some(usize::MAX) | None => None,
			Some(fallback) => Some(fallback),
		}
	}

	/// Whether a token of kind `lexed` satisfies an expectation of terminal `expected`
	/// — exact, or via a contextual keyword's identifier fallback.
	pub fn terminal_matches(&self, lexed: usize, expected: usize) -> bool {
		lexed == expected || self.contextual_fallback(lexed) == Some(expected)
	}

	/// The identifier terminal id a **member-name keyword** `terminal` re-kinds to in
	/// member-access position (`obj.class`), or `None` if it is not one. Distinct from
	/// [`contextual_fallback`](Self::contextual_fallback): this acceptance is scoped to
	/// the Pratt member led (see [`member_name_matches`](Self::member_name_matches)).
	pub fn member_fallback(&self, terminal: usize) -> Option<usize> {
		match self.terminal_member_contextual.get(terminal).copied() {
			Some(usize::MAX) | None => None,
			Some(fallback) => Some(fallback),
		}
	}

	/// Whether a token of kind `lexed` is acceptable as the `name` of a member led —
	/// exact, a contextual fallback, or a member-name keyword re-kinding to `name`.
	pub fn member_name_matches(&self, lexed: usize, name: usize) -> bool {
		self.terminal_matches(lexed, name) || self.member_fallback(lexed) == Some(name)
	}

	/// Attach Pratt specs (by rule id) to a freshly built table. Called by the
	/// builder when a grammar declares a `pratt` rule; a no-op for grammars without.
	pub fn set_pratt_specs(&mut self, specs: Vec<Option<PrattSpec>>) {
		self.pratt_specs = specs;
	}

	/// The Pratt spec for `rule`, if it is a precedence-climbing expression rule.
	pub(crate) fn pratt_spec(&self, rule: usize) -> Option<&PrattSpec> {
		self.pratt_specs.get(rule).and_then(Option::as_ref)
	}

	#[doc(hidden)]
	pub fn set_role_captures(&mut self, captures: Vec<Option<u32>>) {
		self.role_capture = captures;
	}

	pub(crate) fn role_capture(&self, rule: usize) -> Option<u32> {
		self.role_capture.get(rule).copied().flatten()
	}

	#[doc(hidden)]
	pub fn set_rule_roles(&mut self, roles: Vec<Vec<u32>>) {
		self.has_role_boundaries = roles.iter().any(|roles| !roles.is_empty());
		self.rule_roles = roles;
	}

	pub(crate) const fn has_role_boundaries(&self) -> bool {
		self.has_role_boundaries
	}

	pub(crate) fn roles_for_rule(&self, rule: usize) -> &[u32] {
		self.rule_roles.get(rule).map_or(&[], Vec::as_slice)
	}

	/// The [`Predicate`] a zero-width assertion `terminal` must satisfy for its reading to
	/// survive; `None` for a lexed terminal. The driver evaluates it against the lookahead.
	pub(crate) fn predicate(&self, terminal: usize) -> Option<&Predicate> {
		self
			.terminal_predicate
			.get(terminal)
			.and_then(Option::as_ref)
	}

	/// Whether the rule is transparent (produces no node; children inline).
	pub fn is_transparent(&self, rule: usize) -> bool {
		self.rule_transparent.get(rule).copied().unwrap_or(false)
	}

	/// Whether the rule is a greedy optional (`opt_greedy`): the driver drops its ε reading wherever
	/// the non-empty production's first token is present. False for every other rule.
	pub fn is_greedy(&self, rule: usize) -> bool {
		self.rule_greedy.get(rule).copied().unwrap_or(false)
	}

	/// The lexer mode `rule` is pinned to, or [`INHERIT_MODE`] if it inherits its caller's
	/// mode. Callers resolve `INHERIT_MODE` with [`lex_mode_or`](Self::lex_mode_or).
	pub fn lex_mode(&self, rule: usize) -> usize {
		self.lex_mode.get(rule).copied().unwrap_or(0)
	}

	/// The lexer mode to use when entering `rule` given the currently `active` mode: the
	/// rule's pinned mode, or — for an inheriting rule — `active` itself. Pushing this on
	/// entry keeps an inheriting rule in its caller's mode while keeping the mode stack
	/// balanced with the matching pop on exit.
	pub fn lex_mode_or(&self, rule: usize, active: usize) -> usize {
		match self.lex_mode(rule) {
			INHERIT_MODE => active,
			mode => mode,
		}
	}

	/// Number of distinct lexer modes.
	pub fn mode_count(&self) -> usize {
		self.mode_count
	}

	/// Number of rules (including transparent synthetics).
	pub fn rule_count(&self) -> usize {
		self.rule_count
	}

	/// Rule id of the start symbol (the language root).
	pub fn start(&self) -> usize {
		self.start
	}

	/// The id of the (first, non-transparent) rule whose syntax kind matches
	/// `kind`, via the language's `rule_kind` map. This is the inverse used to
	/// re-parse an existing node's source *as the same rule*: a tree node's kind
	/// names exactly one non-transparent rule, so the scan is unambiguous.
	pub fn rule_of_kind<K, ToKind>(&self, kind: K, rule_kind: ToKind) -> Option<usize>
	where
		K: PartialEq,
		ToKind: Fn(usize) -> K,
	{
		(0..self.rule_count).find(|&rule| !self.is_transparent(rule) && rule_kind(rule) == kind)
	}

	/// How trivia attaches to adjacent tokens.
	pub fn trivia_policy(&self) -> TriviaPolicy {
		self.trivia_policy
	}

	fn slot(&self, terminal_id: usize) -> usize {
		if terminal_id == EOF_ID {
			self.terminal_count
		} else {
			terminal_id
		}
	}

	fn lookup(&self, rule: usize, terminal: usize) -> Option<&[Symbol]> {
		// Ids at or beyond `terminal_count` (and not EOF) are not real terminals
		// — e.g. the lexer's error-token id. No production applies; the parser
		// treats them as garbage to skip-and-wrap.
		if terminal != EOF_ID && terminal >= self.terminal_count {
			return None;
		}
		let slot = rule * (self.terminal_count + 1) + self.slot(terminal);
		let prod_idx = (*self.entries.get(slot)?)?;
		Some(&self.productions[prod_idx])
	}

	/// Whether the table carries any conflict cells (i.e. it was compiled allowing
	/// LL(1) conflicts, for the forking parser).
	pub fn has_conflicts(&self) -> bool {
		!self.conflicts.is_empty()
	}

	/// Every production viable for `rule` on `terminal` — one for an unambiguous
	/// cell, several for a conflict cell. This is what a forking driver branches
	/// on; the deterministic [`drive`](Self::drive) instead takes the first
	/// (via [`lookup`](Self::lookup)). Empty when no production applies.
	pub fn lookup_all(&self, rule: usize, terminal: usize) -> Vec<&[Symbol]> {
		if terminal != EOF_ID && terminal >= self.terminal_count {
			return Vec::new();
		}
		let cell = rule * (self.terminal_count + 1) + self.slot(terminal);
		match self.conflicts.binary_search_by_key(&cell, |(c, _)| *c) {
			Ok(i) => self.conflicts[i]
				.1
				.iter()
				.map(|&p| self.productions[p].as_slice())
				.collect(),
			Err(_) => self.lookup(rule, terminal).into_iter().collect(),
		}
	}

	/// Like [`lookup_all`](Self::lookup_all), but a **contextual keyword** lookahead
	/// also contributes the productions of its identifier fallback (so `from`/`type`/…
	/// dispatch as identifiers where no keyword production applies). The keyword's own
	/// productions come first (priority); duplicates are dropped.
	pub fn lookup_all_contextual(&self, rule: usize, terminal: usize) -> Vec<&[Symbol]> {
		let mut prods = self.lookup_all(rule, terminal);
		if let Some(fallback) = self.contextual_fallback(terminal) {
			for p in self.lookup_all(rule, fallback) {
				if !prods
					.iter()
					.any(|q| std::ptr::eq(q.as_ptr(), p.as_ptr()) && q.len() == p.len())
				{
					prods.push(p);
				}
			}
		}
		prods
	}

	pub(crate) fn is_recovery(&self, rule: usize, terminal: usize) -> bool {
		self.recovery_sets[rule].binary_search(&terminal).is_ok()
	}
}

/// Error returned by [`ParseTable::deserialize`].
#[derive(Debug, Error)]
pub enum DeserializeError {
	/// The byte slice ended before all data was read.
	#[error("unexpected end of data")]
	UnexpectedEof,
	/// A tag byte or field had a value that is not defined by the format.
	#[error("invalid tag 0x{value:02x} for field `{field}`")]
	InvalidTag { field: &'static str, value: u8 },
	/// A string field contained invalid UTF-8.
	#[error("string field is not valid UTF-8")]
	InvalidUtf8,
	/// An id in the blob maps to no kind in this language — the data was written for a
	/// different language, or is corrupt. Reported rather than decoded as an error node, so
	/// a foreign blob fails loudly instead of yielding a plausible-looking tree of garbage.
	#[error("no kind for {field} {value} in this language")]
	UnknownId { field: &'static str, value: usize },
	/// The magic bytes did not match `"LL1T"`.
	#[error("magic bytes do not match \"LL1T\"")]
	BadMagic,
	/// The version byte was not recognised.
	#[error("unknown format version {0}")]
	UnknownVersion(u8),
}

// ═══════════════════════════════════════════════════════════════════════════
// Binary serialization / deserialization
// ═══════════════════════════════════════════════════════════════════════════
//
// Layout (all integers little-endian u64):
//
//   [4]  magic   "LL1T"
//   [1]  version 0x05
//   [8]  terminal_count
//   [8]  rule_count
//   [8]  start
//   [8]  mode_count
//   [1]  trivia_policy (u8 tag)
//   array terminal_names    (u64 len, then for each: u64 byte_len, UTF-8 bytes)
//   array rule_names        (same)
//   array rule_transparent  (u64 len, then for each: u8 bool)
//   array rule_greedy       (u64 len, then for each: u8 bool)
//   array lex_mode          (u64 len, then for each: u64 mode index)
//   array entries           (u64 len, then for each: u8 tag + optional u64 index)
//   array productions       (u64 len, then for each: u64 sym_count,
//                              for each sym: u8 tag + u64 index)
//   array follow_sets       (u64 len, then for each: u64 item_count, u64 items…)
//   array recovery_sets     (same shape as follow_sets)
//   array conflicts         (u64 len, then for each: u64 cell_index,
//                              u64 prod_count, u64 prod indices…)

const MAGIC: &[u8; 4] = b"LL1T";
/// Bumped whenever the layout below changes. 14 dropped the `terminal_trivia` array
/// (trivia is a property of the token kind now, not the table) and re-encoded the
/// trivia-policy tag as direction + splitting modifier. A v13 blob has a different layout
/// from this byte on, so it must be rejected rather than misread.
// 19 adds grammar-role boundary action symbols and role IDs on Pratt operators. Older blobs
// cannot decode those tags or the extended Pratt records. 20 adds per-rule capture-action
// metadata used to refine promoted role regions without adding a public action-symbol variant.
// 21 adds the per-rule role layouts used to seed node-owned role boundaries.
const VERSION: u8 = 21;

struct Writer {
	buf: Vec<u8>,
}

impl Writer {
	fn new() -> Self {
		Self { buf: Vec::new() }
	}

	fn u8(&mut self, v: u8) {
		self.buf.push(v);
	}

	fn u64(&mut self, v: u64) {
		self.buf.extend_from_slice(&v.to_le_bytes());
	}

	fn usize(&mut self, v: usize) {
		self.u64(v as u64);
	}

	fn str(&mut self, s: &str) {
		self.usize(s.len());
		self.buf.extend_from_slice(s.as_bytes());
	}

	fn strings(&mut self, ss: &[String]) {
		self.usize(ss.len());
		for s in ss {
			self.str(s);
		}
	}

	fn usize_sets(&mut self, sets: &[Vec<usize>]) {
		self.usize(sets.len());
		for set in sets {
			self.usize(set.len());
			for &item in set {
				self.usize(item);
			}
		}
	}

	fn option_usize(&mut self, v: Option<usize>) {
		match v {
			None => self.u8(0),
			Some(x) => {
				self.u8(1);
				self.usize(x);
			}
		}
	}

	fn symbol(&mut self, s: &Symbol) {
		match s {
			Symbol::Terminal(i) => {
				self.u8(0);
				self.usize(*i);
			}
			Symbol::NonTerminal(i) => {
				self.u8(1);
				self.usize(*i);
			}
			Symbol::NameSlot(i) => {
				self.u8(2);
				self.usize(*i);
			}
			Symbol::RoleStart(role) => {
				self.u8(3);
				self.usize(*role as usize);
			}
			Symbol::RoleEnd(role) => {
				self.u8(4);
				self.usize(*role as usize);
			}
		}
	}

	fn pratt_atom(&mut self, atom: Option<crate::PrattAtom>) {
		match atom {
			None => self.u8(0),
			Some(crate::PrattAtom::Terminal(i)) => {
				self.u8(1);
				self.usize(i);
			}
			Some(crate::PrattAtom::Rule(i)) => {
				self.u8(2);
				self.usize(i);
			}
		}
	}

	fn led_form(&mut self, form: &LedForm) {
		match form {
			LedForm::Infix => self.u8(0),
			LedForm::Postfix => self.u8(1),
			LedForm::Ternary { separator, mid } => {
				self.u8(2);
				self.usize(*separator);
				self.usize(*mid);
			}
			LedForm::Index { close } => {
				self.u8(3);
				self.usize(*close);
			}
			LedForm::Call { separator, close } => {
				self.u8(4);
				self.usize(*separator);
				self.usize(*close);
			}
			LedForm::Member { name } => {
				self.u8(5);
				self.usize(*name);
			}
			LedForm::OptionalIndex { close } => {
				self.u8(6);
				self.usize(*close);
			}
			LedForm::Tail { rule } => {
				self.u8(7);
				self.usize(*rule);
			}
			LedForm::InfixSeq { tail } => {
				self.u8(8);
				self.usize(tail.len());
				for &tok in tail {
					self.usize(tok);
				}
			}
		}
	}
}

impl ParseTable {
	/// Serialize the parse table to a compact binary blob.
	///
	/// The result can be written to a file in a `build.rs` script and later
	/// reconstituted with [`ParseTable::deserialize`].
	pub fn serialize(&self) -> Vec<u8> {
		let mut w = Writer::new();

		w.buf.extend_from_slice(MAGIC);
		w.u8(VERSION);

		w.usize(self.terminal_count);
		w.usize(self.rule_count);
		w.usize(self.start);
		w.usize(self.mode_count);
		w.u8(self.trivia_policy.tag());

		w.strings(&self.terminal_names);
		w.strings(&self.rule_names);

		w.usize(self.terminal_contextual.len());
		for &fallback in &self.terminal_contextual {
			w.usize(fallback);
		}

		w.usize(self.terminal_member_contextual.len());
		for &fallback in &self.terminal_member_contextual {
			w.usize(fallback);
		}

		w.usize(self.terminal_predicate.len());
		for predicate in &self.terminal_predicate {
			match predicate {
				Some(predicate) => {
					w.u8(1);
					predicate.write(&mut w);
				}
				None => w.u8(0),
			}
		}

		w.usize(self.rule_transparent.len());
		for &transparent in &self.rule_transparent {
			w.u8(transparent as u8);
		}

		w.usize(self.rule_greedy.len());
		for &greedy in &self.rule_greedy {
			w.u8(greedy as u8);
		}

		w.usize(self.role_capture.len());
		for &role in &self.role_capture {
			w.option_usize(role.map(|role| role as usize));
		}

		w.usize(self.rule_roles.len());
		for roles in &self.rule_roles {
			w.usize(roles.len());
			for &role in roles {
				w.usize(role as usize);
			}
		}

		w.usize(self.lex_mode.len());
		for &mode in &self.lex_mode {
			w.usize(mode);
		}

		w.usize(self.entries.len());
		for &e in &self.entries {
			w.option_usize(e);
		}

		w.usize(self.productions.len());
		for prod in &self.productions {
			w.usize(prod.len());
			for sym in prod {
				w.symbol(sym);
			}
		}

		w.usize_sets(&self.follow_sets);
		w.usize_sets(&self.recovery_sets);

		w.usize(self.conflicts.len());
		for (cell, prods) in &self.conflicts {
			w.usize(*cell);
			w.usize(prods.len());
			for &p in prods {
				w.usize(p);
			}
		}

		// Pratt specs, sparse: count of rules that have one, then (rule, spec) pairs.
		let pratt: Vec<(usize, &PrattSpec)> = self
			.pratt_specs
			.iter()
			.enumerate()
			.filter_map(|(rule, spec)| spec.as_ref().map(|s| (rule, s)))
			.collect();
		w.usize(pratt.len());
		for (rule, spec) in pratt {
			w.usize(rule);
			w.pratt_atom(spec.atom);
			w.usize(spec.prefix.len());
			for op in &spec.prefix {
				w.usize(op.terminal);
				w.u8(op.right_bp);
				w.usize(op.node_rule);
				w.usize(op.roles[0] as usize);
				w.usize(op.roles[1] as usize);
			}
			w.usize(spec.led.len());
			for op in &spec.led {
				w.usize(op.terminal);
				w.u8(op.left_bp);
				w.u8(op.right_bp);
				w.usize(op.node_rule);
				w.led_form(&op.form);
				match &op.guard {
					Some(guard) => {
						w.u8(1);
						guard.write(&mut w);
					}
					None => w.u8(0),
				}
				w.usize(op.roles.len());
				for role in &op.roles {
					w.usize(*role as usize);
				}
			}
		}

		w.buf
	}

	/// Deserialize a parse table previously produced by [`ParseTable::serialize`].
	pub fn deserialize(data: &[u8]) -> Result<Self, DeserializeError> {
		let mut r = Reader::new(data);

		let magic = r.bytes::<4>()?;
		if &magic != MAGIC {
			return Err(DeserializeError::BadMagic);
		}

		let version = r.u8()?;
		if version != VERSION {
			return Err(DeserializeError::UnknownVersion(version));
		}

		let terminal_count = r.usize()?;
		let rule_count = r.usize()?;
		let start = r.usize()?;
		let mode_count = r.usize()?;
		let trivia_policy = TriviaPolicy::from_tag(r.u8()?)?;

		let terminal_names = r.strings()?;
		let rule_names = r.strings()?;

		let contextual_len = r.usize()?;
		let mut terminal_contextual = Vec::with_capacity(contextual_len);
		for _ in 0..contextual_len {
			terminal_contextual.push(r.usize()?);
		}

		let member_contextual_len = r.usize()?;
		let mut terminal_member_contextual = Vec::with_capacity(member_contextual_len);
		for _ in 0..member_contextual_len {
			terminal_member_contextual.push(r.usize()?);
		}

		let predicate_len = r.usize()?;
		let mut terminal_predicate = Vec::with_capacity(predicate_len);
		for _ in 0..predicate_len {
			if r.u8()? != 0 {
				terminal_predicate.push(Some(Predicate::read(&mut r)?));
			} else {
				terminal_predicate.push(None);
			}
		}

		let transparent_len = r.usize()?;
		let mut rule_transparent = Vec::with_capacity(transparent_len);
		for _ in 0..transparent_len {
			rule_transparent.push(r.u8()? != 0);
		}

		let greedy_len = r.usize()?;
		let mut rule_greedy = Vec::with_capacity(greedy_len);
		for _ in 0..greedy_len {
			rule_greedy.push(r.u8()? != 0);
		}

		let capture_len = r.usize()?;
		let mut role_capture = Vec::with_capacity(capture_len);
		for _ in 0..capture_len {
			role_capture.push(
				r.option_usize()?
					.map(|role| {
						u32::try_from(role).map_err(|_| DeserializeError::UnknownId {
							field: "syntax role",
							value: role,
						})
					})
					.transpose()?,
			);
		}

		let role_rule_len = r.usize()?;
		let mut rule_roles = Vec::with_capacity(role_rule_len);
		for _ in 0..role_rule_len {
			let role_len = r.usize()?;
			let mut roles = Vec::with_capacity(role_len);
			for _ in 0..role_len {
				let role = r.usize()?;
				roles.push(
					u32::try_from(role).map_err(|_| DeserializeError::UnknownId {
						field: "syntax role",
						value: role,
					})?,
				);
			}
			rule_roles.push(roles);
		}

		let lex_mode_len = r.usize()?;
		let mut lex_mode = Vec::with_capacity(lex_mode_len);
		for _ in 0..lex_mode_len {
			lex_mode.push(r.usize()?);
		}

		let entries_len = r.usize()?;
		let mut entries = Vec::with_capacity(entries_len);
		for _ in 0..entries_len {
			entries.push(r.option_usize()?);
		}

		let prod_count = r.usize()?;
		let mut productions = Vec::with_capacity(prod_count);
		for _ in 0..prod_count {
			let sym_count = r.usize()?;
			let mut prod = Vec::with_capacity(sym_count);
			for _ in 0..sym_count {
				prod.push(r.sym()?);
			}
			productions.push(prod);
		}

		let follow_sets = r.usize_sets()?;
		let recovery_sets = r.usize_sets()?;

		let conflicts_len = r.usize()?;
		let mut conflicts = Vec::with_capacity(conflicts_len);
		for _ in 0..conflicts_len {
			let cell = r.usize()?;
			let prod_count = r.usize()?;
			let mut prods = Vec::with_capacity(prod_count);
			for _ in 0..prod_count {
				prods.push(r.usize()?);
			}
			conflicts.push((cell, prods));
		}

		let mut pratt_specs: Vec<Option<PrattSpec>> = vec![None; rule_count];
		let pratt_count = r.usize()?;
		for _ in 0..pratt_count {
			let rule = r.usize()?;
			let atom = r.pratt_atom()?;
			let prefix_len = r.usize()?;
			let mut prefix = Vec::with_capacity(prefix_len);
			for _ in 0..prefix_len {
				let terminal = r.usize()?;
				let right_bp = r.u8()?;
				let node_rule = r.usize()?;
				let first_role = r.usize()?;
				let second_role = r.usize()?;
				prefix.push(crate::PrattPrefix {
					terminal,
					right_bp,
					node_rule,
					roles: [
						u32::try_from(first_role).map_err(|_| DeserializeError::UnknownId {
							field: "syntax role",
							value: first_role,
						})?,
						u32::try_from(second_role).map_err(|_| DeserializeError::UnknownId {
							field: "syntax role",
							value: second_role,
						})?,
					],
				});
			}
			let led_len = r.usize()?;
			let mut led = Vec::with_capacity(led_len);
			for _ in 0..led_len {
				let terminal = r.usize()?;
				let left_bp = r.u8()?;
				let right_bp = r.u8()?;
				let node_rule = r.usize()?;
				let form = r.led_form()?;
				let guard = if r.u8()? != 0 {
					Some(Predicate::read(&mut r)?)
				} else {
					None
				};
				let role_len = r.usize()?;
				let mut roles = Vec::with_capacity(role_len);
				for _ in 0..role_len {
					let role = r.usize()?;
					roles.push(
						u32::try_from(role).map_err(|_| DeserializeError::UnknownId {
							field: "syntax role",
							value: role,
						})?,
					);
				}
				led.push(crate::PrattLed {
					terminal,
					left_bp,
					right_bp,
					node_rule,
					form,
					guard,
					roles,
				});
			}
			if let Some(slot) = pratt_specs.get_mut(rule) {
				*slot = Some(PrattSpec { atom, prefix, led });
			}
		}

		let has_role_boundaries = rule_roles.iter().any(|roles| !roles.is_empty());

		Ok(ParseTable {
			terminal_count,
			rule_count,
			rule_names,
			terminal_names,
			entries,
			productions,
			conflicts,
			follow_sets,
			recovery_sets,
			terminal_contextual,
			terminal_member_contextual,
			terminal_predicate,
			rule_transparent,
			rule_greedy,
			role_capture,
			rule_roles,
			has_role_boundaries,
			lex_mode,
			mode_count,
			trivia_policy,
			start,
			pratt_specs,
		})
	}
}

struct Reader<'a> {
	data: &'a [u8],
	pos: usize,
}

impl<'a> Reader<'a> {
	fn new(data: &'a [u8]) -> Self {
		Self { data, pos: 0 }
	}

	fn bytes<const N: usize>(&mut self) -> Result<[u8; N], DeserializeError> {
		let end = self.pos + N;
		if end > self.data.len() {
			return Err(DeserializeError::UnexpectedEof);
		}
		let arr = self.data[self.pos..end].try_into().unwrap();
		self.pos = end;
		Ok(arr)
	}

	fn u8(&mut self) -> Result<u8, DeserializeError> {
		Ok(self.bytes::<1>()?[0])
	}

	fn u64(&mut self) -> Result<u64, DeserializeError> {
		Ok(u64::from_le_bytes(self.bytes::<8>()?))
	}

	fn usize(&mut self) -> Result<usize, DeserializeError> {
		Ok(self.u64()? as usize)
	}

	fn str(&mut self) -> Result<String, DeserializeError> {
		let len = self.usize()?;
		let end = self.pos + len;
		if end > self.data.len() {
			return Err(DeserializeError::UnexpectedEof);
		}
		let s = std::str::from_utf8(&self.data[self.pos..end])
			.map_err(|_| DeserializeError::InvalidUtf8)?
			.to_owned();
		self.pos = end;
		Ok(s)
	}

	fn strings(&mut self) -> Result<Vec<String>, DeserializeError> {
		let len = self.usize()?;
		let mut v = Vec::with_capacity(len);
		for _ in 0..len {
			v.push(self.str()?);
		}
		Ok(v)
	}

	fn usize_sets(&mut self) -> Result<Vec<Vec<usize>>, DeserializeError> {
		let len = self.usize()?;
		let mut sets = Vec::with_capacity(len);
		for _ in 0..len {
			let item_count = self.usize()?;
			let mut set = Vec::with_capacity(item_count);
			for _ in 0..item_count {
				set.push(self.usize()?);
			}
			sets.push(set);
		}
		Ok(sets)
	}

	fn option_usize(&mut self) -> Result<Option<usize>, DeserializeError> {
		match self.u8()? {
			0 => Ok(None),
			1 => Ok(Some(self.usize()?)),
			v => Err(DeserializeError::InvalidTag {
				field: "Option<usize>",
				value: v,
			}),
		}
	}

	fn sym(&mut self) -> Result<Symbol, DeserializeError> {
		let tag = self.u8()?;
		let idx = self.usize()?;
		match tag {
			0 => Ok(Symbol::Terminal(idx)),
			1 => Ok(Symbol::NonTerminal(idx)),
			2 => Ok(Symbol::NameSlot(idx)),
			3 => Ok(Symbol::RoleStart(u32::try_from(idx).map_err(|_| {
				DeserializeError::UnknownId {
					field: "syntax role",
					value: idx,
				}
			})?)),
			4 => Ok(Symbol::RoleEnd(u32::try_from(idx).map_err(|_| {
				DeserializeError::UnknownId {
					field: "syntax role",
					value: idx,
				}
			})?)),
			v => Err(DeserializeError::InvalidTag {
				field: "Symbol",
				value: v,
			}),
		}
	}

	fn pratt_atom(&mut self) -> Result<Option<crate::PrattAtom>, DeserializeError> {
		let tag = self.u8()?;
		match tag {
			0 => Ok(None),
			1 => Ok(Some(crate::PrattAtom::Terminal(self.usize()?))),
			2 => Ok(Some(crate::PrattAtom::Rule(self.usize()?))),
			value => Err(DeserializeError::InvalidTag {
				field: "PrattAtom",
				value,
			}),
		}
	}

	fn led_form(&mut self) -> Result<LedForm, DeserializeError> {
		let tag = self.u8()?;
		Ok(match tag {
			0 => LedForm::Infix,
			1 => LedForm::Postfix,
			2 => LedForm::Ternary {
				separator: self.usize()?,
				mid: self.usize()?,
			},
			3 => LedForm::Index {
				close: self.usize()?,
			},
			4 => LedForm::Call {
				separator: self.usize()?,
				close: self.usize()?,
			},
			5 => LedForm::Member {
				name: self.usize()?,
			},
			6 => LedForm::OptionalIndex {
				close: self.usize()?,
			},
			7 => LedForm::Tail {
				rule: self.usize()?,
			},
			8 => {
				let len = self.usize()?;
				let mut tail = Vec::with_capacity(len);
				for _ in 0..len {
					tail.push(self.usize()?);
				}
				LedForm::InfixSeq { tail }
			}
			value => {
				return Err(DeserializeError::InvalidTag {
					field: "LedForm",
					value,
				})
			}
		})
	}
}
