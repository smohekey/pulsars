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
	/// Retroactively begin a node for `rule` whose children start at a previously
	/// recorded checkpoint (an index into the event stream) — the append-only form of
	/// [`open_at`](crate::ParseDriver::open_at), used by the precedence climb to enclose an
	/// operand emitted *before* the operator was seen. Replay resolves it to an [`Open`] at
	/// that index; the deterministic [`EventDriver`] instead inserts an [`Open`] directly, so
	/// only the forking path (whose event log must stay append-only for structural sharing)
	/// emits `OpenAt`.
	OpenAt(usize, usize),
	/// A zero-width marker recording the start of a precedence-climb level (a `pratt` rule
	/// activation) at the current output position. Pushed onto a replay-local marker stack;
	/// [`MarkerEnd`](Self::MarkerEnd) pops it. The *relative* form of the climb checkpoint:
	/// it records "where this level began" without an absolute event index, so the forking
	/// driver's per-reading event logs stay mergeable even when the absolute index differs
	/// (the GLL rewrite shares climb activations across readings). Emits no tree structure.
	Marker,
	/// Retroactively begin a `rule` node enclosing everything since the most recent open
	/// [`Marker`](Self::Marker) — the marker-relative form of [`OpenAt`](Self::OpenAt) used by
	/// the precedence climb's wrap. Does not pop the marker (a level wraps repeatedly as it
	/// loops left-associatively). Paired with a following [`Close`](Self::Close).
	OpenAtMarker(usize),
	/// End the current precedence-climb level: pop the most recent [`Marker`](Self::Marker).
	/// Emits no tree structure.
	MarkerEnd,
	/// Begin a structural error node wrapping skipped / unexpected tokens.
	OpenError,
	/// End the most recently opened node (rule or error).
	Close,
	/// Consume the current input terminal into the current node. `mode` is the lexer mode
	/// the token was matched in (so a replay re-lexes it identically); `rekind`, when set,
	/// re-tags a contextual keyword accepted via its identifier fallback (`const from = 1`).
	/// The id-stream [`EventDriver`] has no lexer and records `mode: 0`.
	Advance { mode: usize, rekind: Option<usize> },
	/// Out-of-band diagnostic message at the current position.
	Diagnostic(String),
}

/// How a run of trivia between two significant tokens is divided between the node that
/// ends before it (trailing) and the node that starts after it (leading).
///
/// Two independent choices: which way an *undivided* run goes, and whether a line break
/// divides it at all.
///
/// | policy | `foo⏎\ttwo` | `foo /*c*/ two` |
/// |---|---|---|
/// | `Leading { split_at_newline: false }`  | all leads `two`         | all leads `two`  |
/// | `Leading { split_at_newline: true }`   | `⏎` trails, `\t` leads  | all leads `two`  |
/// | `Trailing { split_at_newline: false }` | all trails `foo`        | all trails `foo` |
/// | `Trailing { split_at_newline: true }`  | `⏎` trails, `\t` leads  | all trails `foo` |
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
	/// An undivided run attaches as *leading* to the following node, so a node owns
	/// nothing after its last significant token.
	Leading {
		/// Whether a line break divides the run: everything up to and including the first
		/// break trails the preceding node, the rest leads the following one. A run with no
		/// break is undivided and goes leading.
		split_at_newline: bool,
	},
	/// An undivided run attaches as *trailing* to the preceding node — so a same-line
	/// comment stays with what it follows.
	Trailing {
		/// As for [`Leading`](Self::Leading), but a run with no break goes trailing.
		split_at_newline: bool,
	},
}

impl Default for TriviaPolicy {
	/// [`Leading`](Self::Leading) without splitting: a node owns nothing past its last
	/// token, which is the least surprising thing for a grammar that has not thought
	/// about trivia ownership.
	fn default() -> Self {
		TriviaPolicy::Leading {
			split_at_newline: false,
		}
	}
}

impl TriviaPolicy {
	/// Bit 0 is the direction, bit 1 whether a break divides the run.
	fn tag(self) -> u8 {
		match self {
			TriviaPolicy::Leading { split_at_newline } => u8::from(split_at_newline) << 1,
			TriviaPolicy::Trailing { split_at_newline } => 1 | (u8::from(split_at_newline) << 1),
		}
	}

	fn from_tag(tag: u8) -> Result<Self, DeserializeError> {
		if tag > 0b11 {
			return Err(DeserializeError::InvalidTag {
				field: "TriviaPolicy",
				value: tag,
			});
		}
		let split_at_newline = tag & 0b10 != 0;
		Ok(if tag & 0b1 == 0 {
			TriviaPolicy::Leading { split_at_newline }
		} else {
			TriviaPolicy::Trailing { split_at_newline }
		})
	}
}

/// An LL(1) parse table built from a [`Language`](crate::Language).
///
/// Build one with [`Language::compile`](crate::Language::compile), then drive
/// the resilient push-down automaton with [`ParseTable::parse`].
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
	/// `terminal_assertion[terminal_id]` – whether the terminal is a zero-width
	/// `[no LineTerminator here]` assertion (a `no_line_terminator` guard). It is never
	/// lexed; on the parser stack it matches no bytes and succeeds only when no line
	/// terminator precedes the lookahead, which realizes ASI's restricted productions.
	terminal_assertion: Vec<bool>,
	/// `terminal_assertion_forbidden[terminal_id]` – for a **follow-gated** assertion
	/// (`not_followed_by_one_of`), the sorted set of terminal ids the lookahead must not be
	/// (unless a line terminator precedes it); `None` for any other terminal. Drives TS
	/// instantiation expressions (`f<T>`).
	terminal_assertion_forbidden: Vec<Option<Vec<usize>>>,
	/// `terminal_assertion_trigger[terminal_id]` – for a **two-token** assertion
	/// (`not_followed_after`), the trigger terminal id: the `terminal_assertion_forbidden`
	/// set is checked against the token *after* the current one, and only when the current
	/// token equals this trigger. `None` for one-token / plain assertions. Drives the
	/// ECMAScript `ExpressionStatement` lookahead restriction for `let` (`let x` / `let [` are
	/// declarations, not `let`-as-identifier expressions).
	terminal_assertion_trigger: Vec<Option<usize>>,
	/// `terminal_assertion_adjacent[terminal_id]` – true for an **adjacency** assertion
	/// (an `adjacent` guard): it matches no bytes and succeeds only when the trivia gap
	/// before the lookahead is empty (the previous token and the lookahead touch). Lets a
	/// token-adjacency rule (`name:` vs `name :`, `a.b` vs `a . b`) be expressed in an
	/// otherwise whitespace-insensitive grammar. `false` for every other terminal.
	terminal_assertion_adjacent: Vec<bool>,
	/// `rule_transparent[rule_id]` – whether the rule produces no node of its
	/// own; its children inline into the parent. True for the synthetic rules
	/// introduced when normalizing `Repeat`, so the tree isn't littered with
	/// implementation-detail wrappers.
	rule_transparent: Vec<bool>,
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
		lex_mode: Vec<usize>,
		mode_count: usize,
		trivia_policy: TriviaPolicy,
		terminal_contextual: Vec<usize>,
		terminal_member_contextual: Vec<usize>,
		terminal_assertion: Vec<bool>,
		terminal_assertion_forbidden: Vec<Option<Vec<usize>>>,
		terminal_assertion_trigger: Vec<Option<usize>>,
		terminal_assertion_adjacent: Vec<bool>,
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
			terminal_assertion,
			terminal_assertion_forbidden,
			terminal_assertion_trigger,
			terminal_assertion_adjacent,
			rule_transparent,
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

	/// Whether the terminal with this id is a zero-width `[no LineTerminator here]`
	/// assertion (a `no_line_terminator` guard): never lexed, matches no bytes, and
	/// succeeds only when no line terminator precedes the lookahead.
	pub fn is_assertion_adjacent(&self, terminal: usize) -> bool {
		self
			.terminal_assertion_adjacent
			.get(terminal)
			.copied()
			.unwrap_or(false)
	}

	pub fn is_assertion(&self, terminal: usize) -> bool {
		self
			.terminal_assertion
			.get(terminal)
			.copied()
			.unwrap_or(false)
	}

	/// For a **follow-gated** assertion (`not_followed_by_one_of`), the sorted set of
	/// terminal ids the lookahead must not be; `None` for a plain `no_line_terminator`
	/// assertion (or any non-assertion).
	/// For a **two-token** assertion (`not_followed_after`), the trigger terminal id — the
	/// `assertion_forbidden` set is then matched against the token *after* the current one,
	/// and only when the current token is this trigger. `None` for one-token / plain assertions.
	pub(crate) fn assertion_trigger(&self, terminal: usize) -> Option<usize> {
		self
			.terminal_assertion_trigger
			.get(terminal)
			.copied()
			.flatten()
	}

	/// The forbidden lookahead set for a follow-gated or two-token assertion (the terminal ids
	/// the gated token must not be); empty for a plain `no_line_terminator` assertion.
	pub(crate) fn assertion_forbidden_set(&self, terminal: usize) -> &[usize] {
		self.assertion_forbidden(terminal).unwrap_or(&[])
	}

	fn assertion_forbidden(&self, terminal: usize) -> Option<&[usize]> {
		self
			.terminal_assertion_forbidden
			.get(terminal)
			.and_then(Option::as_deref)
	}

	/// Whether a follow-gated assertion `terminal` holds at this point: the next token
	/// (`next`) is not in the forbidden set, or a line terminator precedes it (the ASI
	/// escape). For a plain `no_line_terminator` assertion (`forbidden` is `None`) the
	/// guard instead holds only when *no* line terminator precedes the lookahead.
	pub(crate) fn assertion_holds(&self, terminal: usize, next: usize, line_break: bool) -> bool {
		match self.assertion_forbidden(terminal) {
			Some(forbidden) => line_break || forbidden.binary_search(&next).is_err(),
			None => !line_break,
		}
	}

	/// Whether the rule is transparent (produces no node; children inline).
	pub fn is_transparent(&self, rule: usize) -> bool {
		self.rule_transparent.get(rule).copied().unwrap_or(false)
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
const VERSION: u8 = 14;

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

	fn led_form(&mut self, form: LedForm) {
		match form {
			LedForm::Infix => self.u8(0),
			LedForm::Postfix => self.u8(1),
			LedForm::Ternary { separator, mid } => {
				self.u8(2);
				self.usize(separator);
				self.usize(mid);
			}
			LedForm::Index { close } => {
				self.u8(3);
				self.usize(close);
			}
			LedForm::Call { separator, close } => {
				self.u8(4);
				self.usize(separator);
				self.usize(close);
			}
			LedForm::Member { name } => {
				self.u8(5);
				self.usize(name);
			}
			LedForm::Slice { close } => {
				self.u8(6);
				self.usize(close);
			}
			LedForm::Tail { rule } => {
				self.u8(7);
				self.usize(rule);
			}
			LedForm::InfixRep {
				extra,
				count,
				trailing,
			} => {
				self.u8(8);
				self.usize(extra);
				self.u8(count);
				match trailing {
					Some(t) => {
						self.u8(1);
						self.usize(t);
					}
					None => self.u8(0),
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

		w.usize(self.terminal_assertion.len());
		for &assertion in &self.terminal_assertion {
			w.u8(assertion as u8);
		}

		w.usize(self.terminal_assertion_forbidden.len());
		for forbidden in &self.terminal_assertion_forbidden {
			match forbidden {
				Some(ids) => {
					w.u8(1);
					w.usize(ids.len());
					for &id in ids {
						w.usize(id);
					}
				}
				None => w.u8(0),
			}
		}

		w.usize(self.terminal_assertion_trigger.len());
		for &trigger in &self.terminal_assertion_trigger {
			w.option_usize(trigger);
		}

		w.usize(self.terminal_assertion_adjacent.len());
		for &adjacent in &self.terminal_assertion_adjacent {
			w.u8(adjacent as u8);
		}

		w.usize(self.rule_transparent.len());
		for &transparent in &self.rule_transparent {
			w.u8(transparent as u8);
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
			}
			w.usize(spec.led.len());
			for op in &spec.led {
				w.usize(op.terminal);
				w.u8(op.left_bp);
				w.u8(op.right_bp);
				w.usize(op.node_rule);
				w.led_form(op.form);
				w.u8(op.restricted as u8);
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

		let assertion_len = r.usize()?;
		let mut terminal_assertion = Vec::with_capacity(assertion_len);
		for _ in 0..assertion_len {
			terminal_assertion.push(r.u8()? != 0);
		}

		let forbidden_len = r.usize()?;
		let mut terminal_assertion_forbidden = Vec::with_capacity(forbidden_len);
		for _ in 0..forbidden_len {
			if r.u8()? != 0 {
				let n = r.usize()?;
				let mut ids = Vec::with_capacity(n);
				for _ in 0..n {
					ids.push(r.usize()?);
				}
				terminal_assertion_forbidden.push(Some(ids));
			} else {
				terminal_assertion_forbidden.push(None);
			}
		}

		let trigger_len = r.usize()?;
		let mut terminal_assertion_trigger = Vec::with_capacity(trigger_len);
		for _ in 0..trigger_len {
			terminal_assertion_trigger.push(r.option_usize()?);
		}

		let adjacent_len = r.usize()?;
		let mut terminal_assertion_adjacent = Vec::with_capacity(adjacent_len);
		for _ in 0..adjacent_len {
			terminal_assertion_adjacent.push(r.u8()? != 0);
		}

		let transparent_len = r.usize()?;
		let mut rule_transparent = Vec::with_capacity(transparent_len);
		for _ in 0..transparent_len {
			rule_transparent.push(r.u8()? != 0);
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
				prefix.push(crate::PrattPrefix {
					terminal,
					right_bp,
					node_rule,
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
				let restricted = r.u8()? != 0;
				led.push(crate::PrattLed {
					terminal,
					left_bp,
					right_bp,
					node_rule,
					form,
					restricted,
				});
			}
			if let Some(slot) = pratt_specs.get_mut(rule) {
				*slot = Some(PrattSpec { atom, prefix, led });
			}
		}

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
			terminal_assertion,
			terminal_assertion_forbidden,
			terminal_assertion_trigger,
			terminal_assertion_adjacent,
			rule_transparent,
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
			6 => LedForm::Slice {
				close: self.usize()?,
			},
			7 => LedForm::Tail {
				rule: self.usize()?,
			},
			8 => LedForm::InfixRep {
				extra: self.usize()?,
				count: self.u8()?,
				trailing: match self.u8()? {
					0 => None,
					_ => Some(self.usize()?),
				},
			},
			value => {
				return Err(DeserializeError::InvalidTag {
					field: "LedForm",
					value,
				})
			}
		})
	}
}
