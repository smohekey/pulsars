//! The parser driver: a byte-level lockstep **forking** parser, the merged lexer+parser machine
//! and the sole entry point ([`parse`] / [`parse_fragment`]). It forks only at the grammar's
//! genuine conflicts and runs straight-line elsewhere, so it serves conflict-free and
//! conflict-bearing grammars alike.
//!
//! There is **no separate tokenization pass**: a reading ("fork") holds its parse state *and its
//! lexer DFA state* in one plain, cloneable struct, and the whole machine advances **one byte at a
//! time** — each byte is fed to every live fork's DFA (`next_state(state, b)`); when a fork's DFA
//! finalizes a token its parser advances, and at a grammar conflict the fork **clones its struct**
//! to explore both readings. Cloning a plain struct mid-parse is exactly what an `async` future
//! could *not* do — which is why this is explicit state, not coroutines.
//!
//! A fork carries only a cheap append-only event log (never tree nodes); the winning reading's
//! events are [`replay`](crate::builder::replay)ed into the interned tree once. The module starts
//! with the innermost piece, [`ByteLexer`] (the regex DFA driven one byte at a time), then builds
//! the recursive parser stepping and the lockstep fork scheduler on top.

use std::collections::{BinaryHeap, HashMap};
use std::marker::PhantomData;
use std::rc::Rc;

use regex_automata::{dfa::Automaton, Anchored, Input};

use crate::{
	builder::{EventLog, ReplayEvent},
	gss::{Gss, NodeId, ROOT},
	Event, Language, LedForm, Node, ParseTable, PrattAtom, PrattLed, Predicate, Source, Symbol,
	SyntaxTree, TokenKind,
};

/// Lookahead id meaning "end of input" (matches the table's EOF sentinel).
const EOF: usize = usize::MAX;

/// One fork's lexer state, advanced a byte at a time and **cloned on fork**. The DFA `state` is
/// a `StateID` (a `u32`, `Copy`), so the whole lexer is trivially cloneable — the property the
/// async/future version could not give us.
pub(crate) struct ByteLexer<L: Language> {
	/// Lexer mode (selects which DFA); changes only between tokens, at rule boundaries.
	mode: usize,
	/// Byte where the current token began.
	token_start: usize,
	/// Next byte this lexer needs (its read cursor).
	cursor: usize,
	/// Current DFA state for the in-progress token.
	state: regex_automata::util::primitives::StateID,
	/// `(pattern, end)` of the longest match seen for the current token (regex-automata reports
	/// a match one byte late, so `end` is where the token ends and the byte at `end` is lookahead).
	last_match: Option<(u32, usize)>,
	_l: PhantomData<L>,
}

// Manual `Clone` (the derive would wrongly require `L: Clone`; `L` is only a marker). Cloning a
// fork mid-parse is the whole point — and trivial here because every field is `Copy`/`Clone`.
impl<L: Language> Clone for ByteLexer<L> {
	fn clone(&self) -> Self {
		Self {
			mode: self.mode,
			token_start: self.token_start,
			cursor: self.cursor,
			state: self.state,
			last_match: self.last_match,
			_l: PhantomData,
		}
	}
}

/// The result of stepping a [`ByteLexer`] toward the next token.
pub(crate) enum LexStep {
	/// The lexer needs the byte at this position (it is at or past the revealed frontier) — the
	/// fork parks here until the lockstep scheduler reveals it.
	Need(usize),
	/// A token finalized: its terminal `id`, the byte it `start`ed at (after any leading trivia),
	/// the offset just past it (`end`), and whether the kind is `trivia`. The lexer has reset to
	/// lex the next token at `end`.
	///
	/// `trivia` is decided here, from [`TokenKind::is_trivia`], because this is where the kind is
	/// known — the id alone cannot answer it without a second source of truth to disagree with.
	/// `breaking` ([`TokenKind::is_breaking`]) is decided here for the same reason: it is the
	/// grammar's notion of a break, consulted by the zero-width break guards.
	Token {
		id: usize,
		start: usize,
		end: usize,
		trivia: bool,
		breaking: bool,
	},
}

impl<L: Language> ByteLexer<L> {
	/// Begin lexing at byte `start` in `mode`.
	pub fn new(bytes: &[u8], start: usize, mode: usize) -> Self {
		let mut lexer = Self {
			mode,
			token_start: start,
			cursor: start,
			state: Default::default(),
			last_match: None,
			_l: PhantomData,
		};
		lexer.restart(bytes, start);
		lexer
	}

	/// Re-position to lex a fresh token at byte `at` in `mode` — used when the parser needs the
	/// lookahead in a *different* mode than the lexer was last running (mode-dependent lexing:
	/// the same byte is `/`-division here and a regex there, decided per fork). Discards any
	/// in-progress token; the caller re-drives from `at`.
	pub fn reset_to(&mut self, bytes: &[u8], at: usize, mode: usize) {
		self.mode = mode;
		self.restart(bytes, at);
	}

	/// Reset the DFA to the anchored start state for a fresh token beginning at `at`.
	fn restart(&mut self, bytes: &[u8], at: usize) {
		let dfa = <L::TokenKind as TokenKind>::mode_dfa(self.mode);
		self.token_start = at;
		self.cursor = at;
		self.last_match = None;
		self.state = dfa
			.start_state_forward(&Input::new(bytes).range(at..).anchored(Anchored::Yes))
			.expect("anchored DFA start state");
	}

	/// Advance toward the next token, consuming bytes up to `frontier`. Returns [`LexStep::Token`]
	/// when one finalizes, or [`LexStep::Need`] when it must wait for the scheduler to reveal more.
	pub fn step<FromKind>(&mut self, bytes: &[u8], frontier: usize, token_id: &FromKind) -> LexStep
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		let dfa = <L::TokenKind as TokenKind>::mode_dfa(self.mode);
		loop {
			if self.cursor >= bytes.len() {
				// End of input: the final byte's match is reported via the EOI transition.
				let eoi = dfa.next_eoi_state(self.state);
				if dfa.is_match_state(eoi) {
					self.last_match = Some((dfa.match_pattern(eoi, 0).as_u32(), bytes.len()));
				}
				if self.token_start >= bytes.len() && self.last_match.is_none() {
					return LexStep::Token {
						id: EOF,
						start: bytes.len(),
						end: bytes.len(),
						trivia: false,
						breaking: false,
					};
				}
				return self.finalize(bytes, token_id);
			}
			if self.cursor >= frontier {
				return LexStep::Need(self.cursor);
			}
			let b = bytes[self.cursor];
			self.state = dfa.next_state(self.state, b);
			if dfa.is_special_state(self.state) {
				if dfa.is_match_state(self.state) {
					// Match ends *before* this byte (it is lookahead): record and keep going for
					// the longest match — UNLESS the lookahead `b` is forbidden to follow this kind
					// (`not_followed_by_one_of`, e.g. `?.` may not precede a digit so `a?.5` is
					// `a ? .5`). Then skip recording, keeping the previous shorter match — the
					// byte-lexer analogue of `TokenReader`'s one-byte-shorter retry.
					let pattern = dfa.match_pattern(self.state, 0).as_u32();
					let kind = <L::TokenKind as TokenKind>::mode_to_kind(self.mode, pattern);
					let forbidden = kind.forbidden_following();
					let vetoed = !forbidden.is_empty()
						&& self.cursor > self.token_start
						&& forbidden.iter().any(|&(lo, hi)| lo <= b && b <= hi);
					if !vetoed {
						self.last_match = Some((pattern, self.cursor));
					}
					self.cursor += 1;
				} else if dfa.is_dead_state(self.state) {
					return self.finalize(bytes, token_id);
				} else {
					// quit / start / unanchored-start special state: keep consuming.
					self.cursor += 1;
				}
			} else {
				self.cursor += 1;
			}
		}
	}

	/// Resolve the longest match into a token (or a 1-char error token when nothing matched),
	/// then reset to lex the next token starting at the token's end.
	fn finalize<FromKind>(&mut self, bytes: &[u8], token_id: &FromKind) -> LexStep
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		// A start-anchored kind is only a token at byte offset 0; at any other start it is not a
		// match, since leading trivia (a space or comment) advances the offset past 0.
		let matched = match self.last_match {
			Some((pattern, end)) if end > self.token_start => {
				let kind = <L::TokenKind as TokenKind>::mode_to_kind(self.mode, pattern);
				(!kind.is_start_anchored() || self.token_start == 0).then_some((
					token_id(kind),
					end,
					kind.is_trivia(),
					kind.is_breaking(),
				))
			}
			_ => None,
		};
		let (id, end, trivia, breaking) = match matched {
			Some(hit) => hit,
			// No terminal matched at the start: emit a 1-char error token so lexing stays lossless.
			// An error token is never trivia — it must reach the parser to be reported.
			None => {
				let len = utf8_char_len(bytes[self.token_start]).min(bytes.len() - self.token_start);
				(
					token_id(<L::TokenKind as TokenKind>::error()),
					self.token_start + len.max(1),
					false,
					false,
				)
			}
		};
		let start = self.token_start;
		self.restart(bytes, end);
		LexStep::Token {
			id,
			start,
			end,
			trivia,
			breaking,
		}
	}
}

/// Length in bytes of the UTF-8 character starting with `lead` (1–4).
fn utf8_char_len(lead: u8) -> usize {
	if lead < 0x80 {
		1
	} else if lead < 0xE0 {
		2
	} else if lead < 0xF0 {
		3
	} else {
		4
	}
}

/// Test hook: lex the whole `source` one byte at a time through [`ByteLexer`] (frontier fully
/// revealed), returning the significant-token id stream — for diffing the byte-stepped DFA
/// against the token-at-a-time [`TokenReader`](crate::TokenReader).
#[doc(hidden)]
pub fn token_ids<L, FromKind>(source: &str, mode: usize, token_id: FromKind) -> Vec<usize>
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
{
	let bytes = source.as_bytes();
	let mut lexer = ByteLexer::<L>::new(bytes, 0, mode);
	let mut ids = Vec::new();
	loop {
		match lexer.step(bytes, bytes.len(), &token_id) {
			LexStep::Token { id, trivia, .. } => {
				if id == EOF {
					return ids;
				}
				if !trivia {
					ids.push(id);
				}
			}
			LexStep::Need(_) => unreachable!("frontier is the whole input"),
		}
	}
}

// ───────────────────────── The byte-lockstep fork scheduler ─────────────────────────
//
// (First slice: single lexer mode, no Pratt — enough to run the mini grammar and prove the
// machine. Lexer modes and the precedence climb come next, on the same cloneable-struct basis.)

/// One frame of a fork's parse stack. **Checkpoint-free and `Hash`/`Eq`** so the stack can be
/// hash-consed into the GSS: two forks with identical stacks land on the same node and merge.
/// The Pratt climb's retroactive-wrap checkpoint lives in the fork's per-fork `cp_stack` instead
/// (it differs per fork and so can't go in a shared node) — keeping `OpenAtMarker`'s wrap correct.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Frame {
	Sym(Symbol),
	/// Refine the innermost open boundary for `role` to this actually reached
	/// capture point. Emits no public parser event or syntax node.
	RoleCapture(u32),
	/// End-of-rule marker: emit `Close` unless `rule` is transparent; pop the mode stack.
	Close(usize),
	/// Parse an expression for pratt `rule` at minimum binding power `min_bp`.
	PrattExpr {
		rule: usize,
		min_bp: u8,
	},
	/// The return marker of a **shared** climb (the Pratt analogue of [`Close`](Frame::Close)): a
	/// `PrattExpr { rule, min_bp }` at a given position is interned as a call node carrying this
	/// payload, so every fork that climbs the same rule at the same `min_bp` and position shares one
	/// sub-parse and the pop fans out to all callers. Reaching it means the climb level has ended
	/// (its `MarkerEnd` is already emitted); unlike `Close` it emits no event and pops no mode.
	PrattClose {
		rule: usize,
		min_bp: u8,
	},
	/// The led loop at this climb level (wraps from the top of `cp_stack`).
	PrattLed {
		rule: usize,
		min_bp: u8,
	},
	/// Retroactively wrap the events since the top `cp_stack` checkpoint in a `node_rule` node.
	PrattWrap {
		node_rule: usize,
	},
	/// A Pratt member name (`obj.name`): match the name (or a member-keyword like `obj.class` via
	/// `member_fallback`), placed re-kinded to the identifier `name`.
	MemberName {
		name: usize,
	},
	/// A call argument list `( a , b , … )` as a `separator`-list until `close`. `expect_arg`
	/// distinguishes "an argument is next" from "a separator or the close is next" — so a trailing
	/// separator (`f(a,)`) is handled by one-token lookahead at step time.
	PrattArgs {
		rule: usize,
		separator: usize,
		close: usize,
		role: u32,
		expect_arg: bool,
	},
	/// An *optional*-inner index `[ inner? ]` — an empty bracket tail or an indexed tail: peek
	/// after the `[` (now the current token) and push the inner expression only if `close`
	/// doesn't follow immediately.
	OptionalIndexTail {
		rule: usize,
		close: usize,
		role: u32,
	},
}

/// A reading's **priority path** — the fork-branch indices taken to reach it (branch 0 highest
/// priority at each split). A lexicographically-smaller path is higher priority.
///
/// Persistent and **O(1) to clone**: a node conses onto its parent (`Rc`), so forks share their
/// common rank prefix structurally instead of deep-copying a `Vec<u32>`. That matters because
/// ranks can be long (hundreds to thousands of elements in deeply nested grammars) and
/// forks/`seen`-inserts can be numerous — a `Vec` clone would copy the whole path on every fork.
/// Stored head-at-most-recent (each `push` is O(1)); comparison is forward-lexicographic and
/// short-circuits on the shared `Rc` tail (so sibling forks, which share a long prefix, compare
/// cheaply).
#[derive(Clone, Default)]
struct Rank {
	head: Option<Rc<RankNode>>,
	len: usize,
}

struct RankNode {
	value: u32,
	parent: Option<Rc<RankNode>>,
}

impl Rank {
	/// Append a branch index (O(1)).
	fn push(&mut self, value: u32) {
		self.head = Some(Rc::new(RankNode {
			value,
			parent: self.head.take(),
		}));
		self.len += 1;
	}

	/// Append a recorded body delta (O(|delta|)).
	fn extend_from_slice(&mut self, values: &[u32]) {
		for &v in values {
			self.push(v);
		}
	}

	fn len(&self) -> usize {
		self.len
	}

	/// The branch indices from index `base` to the end, in forward order — O(len − base). Used to
	/// snapshot a shared callee's rank delta (`rk_base..`) for grafting onto other callers.
	fn suffix_from(&self, base: usize) -> Vec<u32> {
		let take = self.len.saturating_sub(base);
		let mut out = Vec::with_capacity(take);
		let mut node = &self.head;
		for _ in 0..take {
			let Some(n) = node else { break };
			out.push(n.value);
			node = &n.parent;
		}
		out.reverse();
		out
	}
}

impl PartialEq for Rank {
	fn eq(&self, other: &Self) -> bool {
		self.cmp(other) == std::cmp::Ordering::Equal
	}
}
impl Eq for Rank {}
impl PartialOrd for Rank {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		Some(self.cmp(other))
	}
}
impl Ord for Rank {
	/// Forward-lexicographic compare. The lists are stored head-at-most-recent, so we walk from the
	/// head toward the root and keep the comparison at the *lowest* differing index (each step is a
	/// lower index, so a later non-equal result overrides an earlier one); a tie falls back to length
	/// (a prefix is smaller). Walking stops at the first shared `Rc` cell — sibling forks share their
	/// common prefix as a shared tail, so all lower indices are equal there and need no inspection.
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		use std::cmp::Ordering::Equal;
		let len_ord = self.len.cmp(&other.len);
		let mut a = &self.head;
		let mut b = &other.head;
		// Drop the longer list's surplus high-index elements: they sit at indices the shorter list
		// doesn't have, so they only decide the order when every common index is equal — which is
		// exactly `len_ord`.
		let (mut al, mut bl) = (self.len, other.len);
		while al > bl {
			a = &a.as_ref().expect("len > 0").parent;
			al -= 1;
		}
		while bl > al {
			b = &b.as_ref().expect("len > 0").parent;
			bl -= 1;
		}
		let mut diff = Equal;
		while let (Some(ra), Some(rb)) = (a, b) {
			if Rc::ptr_eq(ra, rb) {
				break;
			}
			let c = ra.value.cmp(&rb.value);
			if c != Equal {
				diff = c;
			}
			a = &ra.parent;
			b = &rb.parent;
		}
		if diff != Equal {
			diff
		} else {
			len_ord
		}
	}
}

impl Drop for Rank {
	/// Unlink iteratively (mirrors `EventLog::drop`): the recursive `Rc<RankNode>` drop would recurse
	/// one frame per element and overflow on a deep (thousands-long) rank. Walk down, freeing each
	/// solely-owned node, stopping at the first still shared by a sibling reading.
	fn drop(&mut self) {
		let mut node = self.head.take();
		while let Some(rc) = node {
			match Rc::try_unwrap(rc) {
				Ok(mut inner) => node = inner.parent.take(),
				Err(_) => break,
			}
		}
	}
}

/// The lexer-mode stack — one entry per open rule, top is the current mode.
///
/// Persistent and **O(1) to clone**, for the same reason as [`Rank`]: a node conses onto its
/// parent (`Rc`), so a fork — and every shared-call continuation ([`CallerCont`]) that snapshots the
/// mode stack — shares its common prefix structurally instead of deep-copying a `Vec<usize>`. That
/// snapshot is the reason the shape matters: a right-recursive rule (`inner*` normalizes to
/// `S = inner S | ε`) is *n* frames deep at the fold point, and a continuation is recorded per call,
/// so the old `Vec` clone made mode-stack copying alone `O(n²)` on a flat list of length n.
#[derive(Clone, Default)]
struct ModeStack {
	head: Option<Rc<ModeNode>>,
}

struct ModeNode {
	mode: usize,
	parent: Option<Rc<ModeNode>>,
}

impl ModeStack {
	/// The current mode (top of the stack), or 0 when empty.
	fn top(&self) -> usize {
		self.head.as_ref().map_or(0, |n| n.mode)
	}

	/// Push a mode (O(1)).
	fn push(&mut self, mode: usize) {
		self.head = Some(Rc::new(ModeNode {
			mode,
			parent: self.head.take(),
		}));
	}

	/// Pop the top mode (O(1)); a no-op when empty. Dropping the popped node touches only itself —
	/// its parent stays alive through the new head — so no chain unwinds here.
	fn pop(&mut self) {
		if let Some(rc) = self.head.take() {
			self.head = rc.parent.clone();
		}
	}
}

impl Drop for ModeStack {
	/// Unlink iteratively (mirrors [`Rank`] / `EventLog`): a right-recursive parse makes the stack
	/// thousands deep, and the recursive `Rc<ModeNode>` drop would recurse one frame per element and
	/// overflow. Walk down, freeing each solely-owned node, stopping at the first still shared.
	fn drop(&mut self) {
		let mut node = self.head.take();
		while let Some(rc) = node {
			match Rc::try_unwrap(rc) {
				Ok(mut inner) => node = inner.parent.take(),
				Err(_) => break,
			}
		}
	}
}

/// One reading. **Plain and `Clone`** — forking is literally `fork.clone()`, which an async
/// future could never be. It carries its own byte lexer (with DFA state), parse stack, the
/// committed parser position, the next significant token (peeked, not yet consumed), and the
/// event log to replay if it wins.
struct Fork<L: Language> {
	lexer: ByteLexer<L>,
	pos: usize,
	/// The peeked lookahead: `(token id, start, end, the mode it was lexed in, whether any trivia
	/// skipped to reach it was breaking)`. Mode-tagged because the same position lexes differently
	/// per mode, so a peek in a new mode invalidates it.
	pending: Option<(usize, usize, usize, usize, bool)>,
	/// The mode the lexer is *currently* lexing the lookahead in (so a resume-after-park
	/// continues rather than restarting). `None` once the lookahead is found.
	look_mode: Option<usize>,
	/// Whether any trivia skipped so far while lexing the current lookahead was breaking — the
	/// grammar's notion of a break in the gap. Accumulated across park/resume (a run can be
	/// revealed in pieces), so it lives on the fork rather than in `lookahead`'s loop. Frozen into
	/// `pending` once the lookahead is found, and reset when a fresh lookahead starts.
	look_breaking: bool,
	/// The lexer-mode stack — one entry per open rule, top is the current mode. The byte model's
	/// payoff: this rides *inside* the cloneable fork, so each reading lexes in its own mode with
	/// no shared cursor. A persistent cons-list ([`ModeStack`]) so the per-call snapshot is O(1).
	modes: ModeStack,
	/// Top of this fork's parse stack in the shared GSS — a `NodeId`, so cloning a fork (to fork)
	/// is O(1), and two forks with identical stacks share this node (the merge point).
	stack: NodeId,
	/// How many precedence-climb levels are currently open (markers emitted minus ended). Replaces
	/// the old absolute-checkpoint stack: the wraps are now marker-*relative* (`Event::Marker` /
	/// `OpenAtMarker` / `MarkerEnd`), so only the open-level *count* is needed (to guard a wrap during
	/// recovery drain). Balanced within any rule body, so it grafts cleanly across a shared-call pop.
	markers_open: usize,
	/// The event log to replay if this fork wins (an Rc cons-list, so `clone` is O(1)).
	events: EventLog,
	/// The byte this fork is waiting for (set when it parks).
	parked_at: usize,
	/// This reading's **priority path**: the fork-branch indices taken to reach it (branch 0 is
	/// highest priority at each split — the earlier-declared alternative first, tightest-binding
	/// led first, prefix before atom). A lexicographically smaller path is higher priority, so
	/// scheduling forks smallest-path-first makes the dedup keep — and the first `Accept` return —
	/// the highest-priority complete reading: the ordering a grammar's alternative and
	/// binding-power declarations imply, which conforms strictly better than FIFO order.
	rank: Rank,
}

impl<L: Language> Clone for Fork<L> {
	fn clone(&self) -> Self {
		Self {
			lexer: self.lexer.clone(),
			pos: self.pos,
			pending: self.pending,
			look_mode: self.look_mode,
			look_breaking: self.look_breaking,
			modes: self.modes.clone(),
			stack: self.stack,
			markers_open: self.markers_open,
			events: self.events.clone(),
			parked_at: self.parked_at,
			rank: self.rank.clone(),
		}
	}
}

/// A fork wrapped for the priority-ordered scheduler. Ordered by the fork's [`rank`](Fork::rank)
/// **reversed**, so the `BinaryHeap` (a max-heap) yields the lexicographically-smallest path —
/// the highest-priority reading — first.
struct Ranked<L: Language>(Fork<L>);

impl<L: Language> PartialEq for Ranked<L> {
	fn eq(&self, other: &Self) -> bool {
		self.0.rank == other.0.rank
	}
}
impl<L: Language> Eq for Ranked<L> {}
impl<L: Language> PartialOrd for Ranked<L> {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		Some(self.cmp(other))
	}
}
impl<L: Language> Ord for Ranked<L> {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		// Reversed: a smaller rank is "greater" so the max-heap pops it first.
		other.0.rank.cmp(&self.0.rank)
	}
}

/// The outcome of stepping a fork as far as the revealed bytes allow.
enum Step<L: Language> {
	Parked(usize),
	Accept,
	/// The reading failed (a real parse error) — a recovery casualty.
	Dead,
	/// The reading merged into another that already reached this config (GSS dedup), or suspended
	/// at a shared call whose body another reading is parsing — *not* a casualty, just dropped (its
	/// continuation is recorded on the call node and resumes via the pop fan-out).
	Merged,
	/// Fork into children at a grammar conflict: the scheduler appends each child's branch index to
	/// its `rank` (the priority path).
	Fork(Vec<Fork<L>>),
	/// Resume readings from a shared-call pop fan-out (or a late caller catching a prior completion).
	/// Unlike [`Fork`](Step::Fork) the `rank` is already final — these are distinct continuations,
	/// not ranked branches — so the scheduler adds them without appending an index.
	Spawn(Vec<Fork<L>>),
}

/// A caller's continuation, saved when it reaches a shared call node, to resume on the pop fan-out:
/// the stack below the call is the GSS parent; this holds the rest of the per-fork state.
struct CallerCont {
	events: EventLog,
	modes: ModeStack,
	markers_open: usize,
	rank: Rank,
}

/// A completed parse of a shared callee, kept so a *late* caller (one that arrives after the body
/// finished) still receives the result. The body's contribution past the first caller's prefix
/// (`call_base`) is held **lazily** — the full event log and rank at close, plus the base to
/// measure the delta against — and materialized (`delta_since` / `suffix_from`) only when a late
/// caller actually consumes it. Late callers are rare, so recording a completion stays O(1);
/// eagerly copying the delta on every pop was O(depth) per pop, i.e. O(n²) on a right-recursive
/// (list) rule, whose n-deep unwind grafts a linearly-growing suffix at each level.
struct Completion {
	end_pos: usize,
	events: EventLog,
	ev_base: EventLog,
	rank: Rank,
	rk_base: usize,
}

impl Completion {
	/// Materialize the body delta (events/rank past the first caller's base) for a late caller.
	fn deltas(&self) -> (Vec<ReplayEvent>, Vec<u32>) {
		(
			self.events.delta_since(&self.ev_base),
			self.rank.suffix_from(self.rk_base),
		)
	}
}

impl<L: Language> Fork<L> {
	/// The current lexer mode (top of the mode stack).
	fn mode(&self) -> usize {
		self.modes.top()
	}

	/// Peek the next significant token at the committed position, lexed in `needed` mode. Drives
	/// the byte lexer over revealed bytes (skipping trivia); `Err(pos)` = needs the byte at `pos`
	/// (park). Caches the result (mode-tagged) until [`consume`](Self::consume) or a mode change.
	fn lookahead<FromKind>(
		&mut self,
		needed: usize,
		bytes: &[u8],
		frontier: usize,
		token_id: &FromKind,
	) -> Result<(usize, usize, usize), usize>
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		if let Some((id, start, end, m, _)) = self.pending
			&& m == needed
		{
			return Ok((id, start, end));
		}
		// (Re)lex in `needed` unless the lexer is already mid-lexing this lookahead in that mode.
		// A re-lex re-scans the trivia gap from `self.pos`, so the break accumulation restarts.
		if self.pending.is_some() || self.look_mode != Some(needed) {
			self.lexer.reset_to(bytes, self.pos, needed);
			self.pending = None;
			self.look_mode = Some(needed);
			self.look_breaking = false;
		}
		loop {
			match self.lexer.step(bytes, frontier, token_id) {
				LexStep::Need(p) => return Err(p),
				LexStep::Token {
					id,
					start,
					end,
					trivia,
					breaking,
				} => {
					if id != EOF && trivia {
						self.look_breaking |= breaking;
						continue;
					}
					self.pending = Some((id, start, end, needed, self.look_breaking));
					self.look_mode = None;
					return Ok((id, start, end));
				}
			}
		}
	}

	/// Whether any trivia skipped to reach the current lookahead was breaking — the grammar's
	/// notion of a break in the gap before it. Valid after a [`lookahead`](Self::lookahead) at the
	/// committed position; the zero-width break guards consult it in place of a byte scan.
	fn lookahead_breaking(&self) -> bool {
		self.pending.is_some_and(|(.., breaking)| breaking)
	}

	/// Peek the significant token (its id and end offset) starting at byte `at` in `mode`,
	/// *without* disturbing this fork's own lookahead state — for a multi-token lookahead
	/// predicate. Uses a scratch lexer; `Err(pos)` means it needs the byte at `pos` (park).
	fn peek_after<FromKind>(
		&self,
		at: usize,
		bytes: &[u8],
		frontier: usize,
		token_id: &FromKind,
		mode: usize,
	) -> Result<(usize, usize), usize>
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		let mut lexer = ByteLexer::<L>::new(bytes, at, mode);
		loop {
			match lexer.step(bytes, frontier, token_id) {
				LexStep::Need(p) => return Err(p),
				LexStep::Token {
					id, end, trivia, ..
				} => {
					if id != EOF && trivia {
						continue;
					}
					return Ok((id, end));
				}
			}
		}
	}

	/// The id of the significant token `offset` positions ahead (0 is the current lookahead),
	/// for a lookahead predicate. Chains [`peek_after`](Self::peek_after) from each token's end;
	/// once EOF is reached it stays EOF. `Err(pos)` parks on the byte at `pos`.
	fn token_at<FromKind>(
		&mut self,
		offset: usize,
		bytes: &[u8],
		frontier: usize,
		token_id: &FromKind,
		mode: usize,
	) -> Result<usize, usize>
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		let (mut id, _, mut at) = self.lookahead(mode, bytes, frontier, token_id)?;
		for _ in 0..offset {
			if id == EOF {
				break;
			}
			let (next_id, next_end) = self.peek_after(at, bytes, frontier, token_id, mode)?;
			id = next_id;
			at = next_end;
		}
		Ok(id)
	}

	/// Evaluate a zero-width guard `predicate` against the lookahead. `Ok(true)` / `Ok(false)`
	/// is whether the reading survives; `Err(pos)` parks on the byte at `pos`. `Any` / `All`
	/// short-circuit, so a deeper lookahead is only lexed when a member actually needs it.
	fn eval_predicate<FromKind>(
		&mut self,
		predicate: &Predicate,
		bytes: &[u8],
		frontier: usize,
		token_id: &FromKind,
		mode: usize,
	) -> Result<bool, usize>
	where
		FromKind: Fn(L::TokenKind) -> usize,
	{
		Ok(match predicate {
			Predicate::Break => {
				// A break in the gap before the lookahead — the grammar's notion, accumulated as
				// the lookahead skipped trivia. Ensure it is lexed, then read the flag.
				self.lookahead(mode, bytes, frontier, token_id)?;
				self.lookahead_breaking()
			}
			Predicate::Adjacent => {
				let (_, start, _) = self.lookahead(mode, bytes, frontier, token_id)?;
				start == self.pos
			}
			Predicate::TokenIn { offset, set } => {
				let tok = self.token_at(*offset, bytes, frontier, token_id, mode)?;
				set.binary_search(&tok).is_ok()
			}
			Predicate::Not(inner) => !self.eval_predicate(inner, bytes, frontier, token_id, mode)?,
			Predicate::All(members) => {
				let mut holds = true;
				for member in members {
					if !self.eval_predicate(member, bytes, frontier, token_id, mode)? {
						holds = false;
						break;
					}
				}
				holds
			}
			Predicate::Any(members) => {
				let mut holds = false;
				for member in members {
					if self.eval_predicate(member, bytes, frontier, token_id, mode)? {
						holds = true;
						break;
					}
				}
				holds
			}
		})
	}

	/// Commit the peeked token: record an `Advance` (in the mode it was lexed) and advance.
	fn consume(&mut self, end: usize, mode: usize, rekind: Option<usize>) {
		self.events.push(Event::Advance { mode, rekind });
		self.pos = end;
		self.pending = None;
		// A fresh lookahead begins at the new position; its break scan starts clean. The re-lex
		// branch may not fire (same mode, `pending` already `None`), so clear it here too.
		self.look_breaking = false;
	}
}

/// How a GSS node is interned. Body frames key by `(frame, parent)` (the cactus: identical stacks
/// share, but a call from a different context mints a distinct node). A **call/return node** keys
/// parent-independently by `(return-frame, call-position)`, so every reading that calls the same
/// nonterminal/climb at the same position interns to ONE node and accumulates the callers'
/// continuations as parents (the graph edge) — the parse of the callee runs once and the pop fans
/// out over all parents. This is the only difference from the plain cactus.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum GssKey {
	Frame(Frame, NodeId),
	Call(Frame, usize),
}

/// The hash-consed parse stack shared by all forks: a node = a `Frame` pushed onto a parent.
type StackGss = Gss<GssKey, Frame>;

fn push_frame(gss: &mut StackGss, stack: NodeId, frame: Frame) -> NodeId {
	gss.push(GssKey::Frame(frame, stack), frame, stack)
}
/// Find-or-create the shared call/return node for `ret` (a `Close`/return frame marking where the
/// callee returns) at call position `pos`, recording `cont` (the caller's continuation stack) as a
/// parent. Returns `(node, is_new)`; `is_new` is true only for the first caller — which seeds the
/// callee parse — while later callers just register their continuation and resume on the pop.
fn push_call(gss: &mut StackGss, cont: NodeId, ret: Frame, pos: usize) -> (NodeId, bool) {
	let before = gss.len();
	let node = gss.push(GssKey::Call(ret, pos), ret, cont);
	(node, gss.len() > before)
}
fn pop_frame(gss: &StackGss, stack: NodeId) -> NodeId {
	gss.parents(stack).first().copied().unwrap_or(ROOT)
}

/// Rank-aware GSS dedup. Records that `config = (stack, pos)` was reached by a reading of priority
/// `rank`, returning whether that reading should proceed: admit it if the config is new, **or** if
/// `rank` is strictly higher-priority (lexicographically smaller) than the best reading that
/// previously reached it — a later but better reading must override the earlier one.
///
/// A plain insertion-order set pins whichever reading was *generated* first, but the shared-call pop
/// fan-out can generate a lower-priority continuation before a higher-priority one (a shorter caller
/// prefix grafted with a longer body delta outranks a longer prefix grafted with a shorter body,
/// while the *combined* rank is the reverse). Insertion order then ≠ priority order. That is the
/// dangling-else bug: `if (a) if (b) c; else d` — the inner `opt(else…)` returns empty, so the outer
/// `opt-else` is called at the same `else` position and the two intern to one shared call node; both
/// readings reconverge at the same `(ROOT, EOF)` config, and the first-generated (outer-binding) one
/// wrongly claimed it. Comparing ranks makes the nearest-binding reading win regardless of order.
/// Superseded heap entries are skipped lazily on pop (Dijkstra-style lazy deletion).
fn claim(seen: &mut HashMap<(NodeId, usize), Rank>, config: (NodeId, usize), rank: &Rank) -> bool {
	match seen.get_mut(&config) {
		Some(best) => {
			if *rank < *best {
				*best = rank.clone();
				true
			} else {
				false
			}
		}
		None => {
			seen.insert(config, rank.clone());
			true
		}
	}
}
fn top_frame(gss: &StackGss, stack: NodeId) -> Option<Frame> {
	gss.payload(stack).copied()
}

/// The shared-call **pop fan-out**: the callee body of `node` is complete at `fork`. Record the
/// completion (for late callers) and resume every registered caller's continuation. Used by both a
/// nonterminal `Close` and a shared Pratt-climb `PrattClose`.
///
/// The **first caller** (`primary`, from `call_base`) is the one whose prefix the body was actually
/// built on, so `fork` already carries `primary-prefix ++ body` in its events and rank. That caller
/// resumes by **reusing `fork`'s events/rank as-is** — no delta walk, no re-push (`fork.clone()` is
/// O(1)); only its modes/markers reset to the caller's saved continuation. Every *other* caller (real
/// sharing across forks — Pratt operand positions, ambiguity) genuinely needs the body grafted onto
/// a *different* prefix, which a prefix-sharing cons-list can only do by re-consing — O(delta) each,
/// inherent. The delta is therefore computed **lazily**, once, only if such a caller exists.
///
/// This is the fix for the O(n²) on a right-recursive (list) rule: its n-deep unwind has one caller
/// per level (the primary), so eagerly copying a linearly-growing suffix at each level — the old
/// behaviour — was quadratic; reusing the primary's own events makes it O(n).
#[allow(clippy::too_many_arguments)]
fn pop_fanout<L: Language>(
	fork: &Fork<L>,
	gss: &StackGss,
	node: NodeId,
	ev_snapshot: &EventLog,
	rk_base: usize,
	primary: NodeId,
	edge_state: &HashMap<(NodeId, NodeId), CallerCont>,
	pops: &mut HashMap<NodeId, Vec<Completion>>,
) -> Vec<Fork<L>> {
	let end_pos = fork.pos;
	pops.entry(node).or_default().push(Completion {
		end_pos,
		events: fork.events.clone(),
		ev_base: ev_snapshot.clone(),
		rank: fork.rank.clone(),
		rk_base,
	});
	let parents: Vec<NodeId> = gss.parents(node).to_vec();
	let mut resumes = Vec::with_capacity(parents.len());
	// The body delta, materialized at most once and only for non-primary callers (see the doc).
	let mut graft: Option<(Vec<ReplayEvent>, Vec<u32>)> = None;
	for cont in parents {
		let cs = &edge_state[&(node, cont)];
		// Resume each caller's continuation: events/modes/markers/rank grafted onto that caller's
		// saved prefix (the delta past the first caller's base). Two callers with different
		// continuations may resume from the *same* shared body and reconverge at one config; the
		// rank-aware [`claim`] dedup then keeps the higher-priority reading regardless of fan-out
		// order (the dangling-else fix).
		let mut r = fork.clone();
		r.stack = cont;
		r.pos = end_pos;
		r.pending = None;
		r.look_mode = None;
		if cont == primary {
			// The body was built on this caller's prefix: `fork.events`/`fork.rank` are already
			// `prefix ++ body`. Reuse them; only the mode/marker frames reset to the caller's.
			r.modes = cs.modes.clone();
			r.markers_open = cs.markers_open;
		} else {
			let (ev_delta, rk_delta) = graft.get_or_insert_with(|| {
				(
					fork.events.delta_since(ev_snapshot),
					fork.rank.suffix_from(rk_base),
				)
			});
			r.events = cs.events.clone();
			for e in ev_delta.iter() {
				r.events.push(e.clone());
			}
			r.modes = cs.modes.clone();
			r.markers_open = cs.markers_open;
			r.rank = cs.rank.clone();
			r.rank.extend_from_slice(rk_delta);
		}
		resumes.push(r);
	}
	resumes
}

/// Does any ancestor frame expect `terminal`? (The GSS-stack analogue of `fork_is_anchor` in the
/// token driver — a sync point for inserting a missing token during recovery.) Pratt frames are
/// not sync points; EOF always anchors.
fn is_anchor(gss: &StackGss, table: &ParseTable, mut stack: NodeId, terminal: usize) -> bool {
	if terminal == EOF {
		return true;
	}
	while stack != ROOT {
		match top_frame(gss, stack) {
			Some(Frame::Sym(Symbol::Terminal(t) | Symbol::NameSlot(t))) if t == terminal => return true,
			Some(Frame::Sym(Symbol::NonTerminal(s))) => {
				if !table.lookup_all(s, terminal).is_empty() || table.is_recovery(s, terminal) {
					return true;
				}
			}
			Some(Frame::Close(rule)) if table.is_recovery(rule, terminal) => return true,
			_ => {}
		}
		stack = pop_frame(gss, stack);
	}
	false
}

/// Run the byte-lockstep forking parser; return the winning reading's events (for replay), or
/// `None` if nothing parses the whole input.
fn run<L, FromKind>(
	table: &ParseTable,
	bytes: &[u8],
	token_id: &FromKind,
	start: usize,
) -> Option<Vec<ReplayEvent>>
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
{
	// Step a fork as far as the revealed bytes allow: process zero-width frames and consume tokens
	// until it parks (needs a byte), accepts, dies, or forks. On consuming a token it checks the
	// `seen` set: if another reading already reached this exact `(stack, pos)` config, this one is
	// **merged** away (returns `Dead`) — the GSS-backed dedup that keeps the fork count bounded.
	// Ten parameters is the GSS scheduler's working state threaded explicitly. Bundling it
	// into one struct would force a single `&mut` borrow across the whole call, which the
	// body relies on splitting (it mutates `seen`, `pops` and `gss` in overlapping scopes).
	#[allow(clippy::too_many_arguments)]
	fn step_fork<L, FromKind>(
		fork: &mut Fork<L>,
		gss: &mut StackGss,
		seen: &mut HashMap<(NodeId, usize), Rank>,
		edge_state: &mut HashMap<(NodeId, NodeId), CallerCont>,
		pops: &mut HashMap<NodeId, Vec<Completion>>,
		call_base: &mut HashMap<NodeId, (EventLog, usize, NodeId)>,
		table: &ParseTable,
		bytes: &[u8],
		frontier: usize,
		token_id: &FromKind,
	) -> Step<L>
	where
		L: Language,
		FromKind: Fn(L::TokenKind) -> usize,
	{
		loop {
			macro_rules! look {
				($needed:expr) => {
					match fork.lookahead($needed, bytes, frontier, token_id) {
						Ok(tok) => tok,
						Err(p) => return Step::Parked(p),
					}
				};
			}
			// After consuming a token, merge this reading away if its config was already reached.
			macro_rules! dedup_or_dead {
				() => {
					if !claim(seen, (fork.stack, fork.pos), &fork.rank) {
						return Step::Merged;
					}
				};
			}

			match top_frame(gss, fork.stack) {
				None => {
					let (id, _, _) = look!(fork.mode());
					return if id == EOF { Step::Accept } else { Step::Dead };
				}
				Some(Frame::Close(rule)) => {
					let node = fork.stack;
					if !table.is_transparent(rule) {
						fork.events.push(Event::Close);
					}
					if let Some((ev_snapshot, rk_base, primary)) = call_base.get(&node) {
						// Shared call node: the callee's body is complete. Fan the return out to every
						// registered caller's continuation (the partial-suffix sharing the cactus can't do).
						let resumes = pop_fanout(
							fork,
							gss,
							node,
							ev_snapshot,
							*rk_base,
							*primary,
							edge_state,
							pops,
						);
						return Step::Spawn(resumes);
					}
					// Regular (non-shared) Close — a Pratt rule's climb end, etc.
					fork.stack = pop_frame(gss, node);
					fork.modes.pop();
				}
				Some(Frame::PrattClose { .. }) => {
					// A shared climb has ended (its `MarkerEnd` is already emitted): fan the return out
					// to every caller that climbed here. Always a call node — `PrattClose` is only ever
					// minted as a `push_call` payload in the `PrattExpr` arm, with `call_base` set.
					let node = fork.stack;
					let (ev_snapshot, rk_base, primary) = call_base
						.get(&node)
						.expect("a PrattClose node is always a shared climb call");
					let resumes = pop_fanout(
						fork,
						gss,
						node,
						ev_snapshot,
						*rk_base,
						*primary,
						edge_state,
						pops,
					);
					return Step::Spawn(resumes);
				}
				Some(Frame::Sym(Symbol::RoleStart(role))) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.events.push(Event::RoleStart(role));
				}
				Some(Frame::Sym(Symbol::RoleEnd(role))) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.events.push(Event::RoleEnd(role));
				}
				Some(Frame::RoleCapture(role)) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.events.push_role_capture(role);
				}
				Some(Frame::Sym(Symbol::Terminal(t))) => {
					let mode = fork.mode();
					// A zero-width assertion consumes no token and emits no event: its reading
					// survives only when its predicate holds against the lookahead.
					if let Some(predicate) = table.predicate(t) {
						match fork.eval_predicate(predicate, bytes, frontier, token_id, mode) {
							Ok(true) => fork.stack = pop_frame(gss, fork.stack),
							Ok(false) => return Step::Dead,
							Err(p) => return Step::Parked(p),
						}
						continue;
					}
					let (id, _, end) = look!(mode);
					if table.terminal_matches(id, t) {
						let rekind = (id != t && table.contextual_fallback(id) == Some(t)).then_some(t);
						fork.stack = pop_frame(gss, fork.stack);
						fork.consume(end, mode, rekind);
						dedup_or_dead!();
					} else {
						return Step::Dead;
					}
				}
				Some(Frame::Sym(Symbol::NameSlot(name))) => {
					// A name slot accepts the identifier `name`, its contextual fallback, or a
					// name-fallback keyword re-kinded to `name` — a reserved word usable as an
					// identifier at this declared position only.
					let mode = fork.mode();
					let (id, _, end) = look!(mode);
					if table.member_name_matches(id, name) {
						fork.stack = pop_frame(gss, fork.stack);
						fork.consume(end, mode, Some(name));
						dedup_or_dead!();
					} else {
						return Step::Dead;
					}
				}
				Some(Frame::Sym(Symbol::NonTerminal(a))) => {
					if let Some(role) = table.role_capture(a) {
						fork.stack = pop_frame(gss, fork.stack);
						fork.events.push_role_capture(role);
						continue;
					}
					// A Pratt rule: enter the precedence climb on the stack.
					if table.pratt_spec(a).is_some() {
						let entered = table.lex_mode_or(a, fork.mode());
						fork.stack = pop_frame(gss, fork.stack);
						fork.modes.push(entered);
						fork.stack = push_frame(gss, fork.stack, Frame::Close(a));
						fork.stack = push_frame(gss, fork.stack, Frame::PrattExpr { rule: a, min_bp: 0 });
						continue;
					}
					let (id, _, _) = look!(table.lex_mode_or(a, fork.mode()));
					let prods = table.lookup_all_contextual(a, id);
					// Greedy optional: a rule the grammar declared greedy (`opt_greedy`) commits to
					// its non-empty production wherever that production's first token is present,
					// dropping the empty (ε) reading. `lookup_all_contextual` already returns only the
					// productions applicable to this lookahead, so "a non-empty production is present"
					// *is* "the lookahead is in FIRST(non-empty)". Without the prune both readings fork
					// and the losing ε one survives to EOF under the byte lockstep — correct but
					// super-linear on an ambiguous optional; the grammar declares where to prune.
					//
					// This carries no language-specific knowledge (no assertion / contextual-keyword /
					// single-symbol special-casing): the preference lives in the grammar, so the engine
					// applies it uniformly wherever `is_greedy` is set — the author owns the choice,
					// including that a committed multi-symbol body has no ε fallback if it fails.
					let greedy = table.is_greedy(a)
						&& prods.iter().any(|p| p.is_empty())
						&& prods.iter().any(|p| !p.is_empty());
					let selected: Vec<Vec<Symbol>> = if greedy {
						prods
							.iter()
							.filter(|p| !p.is_empty())
							.map(|p| p.to_vec())
							.collect()
					} else {
						prods.iter().map(|p| p.to_vec()).collect()
					};
					if selected.is_empty() {
						return Step::Dead;
					}
					// Call `a` at this position through a shared, **parent-independent** call node, so
					// every reading that calls `a` here interns to one node and accumulates the callers'
					// continuations as parents. The first caller seeds the body once (on top of the call
					// node); the rest register their continuation and resume on the pop fan-out (the
					// `Frame::Close` arm above) — the partial-suffix sharing the cactus key couldn't do.
					let callpos = fork.pos;
					let cont = pop_frame(gss, fork.stack);
					let (callnode, is_new) = push_call(gss, cont, Frame::Close(a), callpos);
					edge_state
						.entry((callnode, cont))
						.or_insert_with(|| CallerCont {
							events: fork.events.clone(),
							modes: fork.modes.clone(),
							markers_open: fork.markers_open,
							rank: fork.rank.clone(),
						});
					if is_new {
						// First caller: seed the body once, on top of the shared call node. `call_base`
						// records where the body delta begins (this caller's events/rank lengths) and which
						// continuation is the primary — the one whose prefix the body is built on, so the
						// pop fan-out can resume it without re-materializing the delta.
						call_base.insert(callnode, (fork.events.clone(), fork.rank.len(), cont));
						if selected.len() == 1 {
							fork.stack = callnode;
							expand_body(fork, gss, table, a, &selected[0]);
						} else {
							let children = selected
								.iter()
								.map(|prod| {
									let mut child = fork.clone();
									child.stack = callnode;
									expand_body(&mut child, gss, table, a, prod);
									child
								})
								.collect();
							return Step::Fork(children);
						}
					} else if let Some(comps) = pops.get(&callnode) {
						// Late caller: the body already completed. Resume this continuation from each
						// recorded completion (grafting the body delta onto this caller's own prefix);
						// any *future* completion reaches it via the pop fan-out (it is now a parent).
						let resumes: Vec<Fork<L>> = comps
							.iter()
							.map(|c| {
								let (ev_delta, rk_delta) = c.deltas();
								let mut r = fork.clone();
								r.stack = cont;
								r.pos = c.end_pos;
								r.pending = None;
								r.look_mode = None;
								for e in &ev_delta {
									r.events.push(e.clone());
								}
								r.rank.extend_from_slice(&rk_delta);
								r
							})
							.collect();
						return Step::Spawn(resumes);
					} else {
						// Body still in progress: suspend. The continuation is registered; it resumes
						// when the body completes (the `Close` fan-out).
						return Step::Merged;
					}
				}
				Some(Frame::PrattExpr { rule, min_bp }) => {
					let spec = table
						.pratt_spec(rule)
						.expect("pratt frame names a pratt rule");
					let mode = fork.mode();
					// Lex BEFORE interning the call node: if this parks, `fork.stack` still has the
					// `PrattExpr` frame on top, so the resume re-enters this arm cleanly (and only then
					// — once, with the lookahead cached — creates the shared node as the first caller).
					let (tok, _, _) = look!(mode);
					let prefix = spec.prefix_of(tok).copied();
					let atom_applies = match spec.atom {
						Some(PrattAtom::Terminal(tt)) => tt == tok,
						Some(PrattAtom::Rule(rr)) => !table.lookup_all_contextual(rr, tok).is_empty(),
						None => false,
					};
					// Climb `rule` at `min_bp` from here through a shared, parent-independent call node
					// keyed `(PrattClose{rule,min_bp}, pos)` — the Pratt analogue of the nonterminal call
					// above. Every fork that reaches the same climb at the same position interns to one
					// node; the first caller seeds the climb once and the rest resume on the pop fan-out
					// (the `PrattClose` arm). This is the perf lever for climb-heavy grammars: expressions
					// re-climb the same operand position at the same `min_bp` across many forks.
					let callpos = fork.pos;
					let cont = pop_frame(gss, fork.stack);
					let (callnode, is_new) =
						push_call(gss, cont, Frame::PrattClose { rule, min_bp }, callpos);
					edge_state
						.entry((callnode, cont))
						.or_insert_with(|| CallerCont {
							events: fork.events.clone(),
							modes: fork.modes.clone(),
							markers_open: fork.markers_open,
							rank: fork.rank.clone(),
						});
					if !is_new {
						if let Some(comps) = pops.get(&callnode) {
							// Late caller: the climb already completed — resume from each recorded
							// completion; any future completion reaches this caller via the fan-out.
							let resumes: Vec<Fork<L>> = comps
								.iter()
								.map(|c| {
									let (ev_delta, rk_delta) = c.deltas();
									let mut r = fork.clone();
									r.stack = cont;
									r.pos = c.end_pos;
									r.pending = None;
									r.look_mode = None;
									for e in &ev_delta {
										r.events.push(e.clone());
									}
									r.rank.extend_from_slice(&rk_delta);
									r
								})
								.collect();
							return Step::Spawn(resumes);
						}
						// Climb still in progress: suspend; resume on the `PrattClose` fan-out.
						return Step::Merged;
					}
					// First caller: seed the climb body once, on top of the shared call node. `call_base`
					// marks where the body delta begins (this caller's events/rank lengths, before the
					// opening `Marker`) and the primary continuation (reused without a delta on the pop).
					call_base.insert(callnode, (fork.events.clone(), fork.rank.len(), cont));
					fork.stack = callnode;
					// Open a climb level with a marker-*relative* checkpoint (`Event::Marker`) rather
					// than an absolute event index: the wrap encloses from the marker, so the event
					// stream stays position-independent and can be grafted onto another caller's prefix
					// when the climb node is shared across forks (the GSS pop fan-out).
					fork.events.push(Event::Marker);
					fork.markers_open += 1;
					match (prefix, atom_applies) {
						(Some(op), true) => {
							let mut pfx = fork.clone();
							pfx.events.push_pratt_owner_start(op.node_rule);
							pfx.stack = push_frame(gss, pfx.stack, Frame::PrattLed { rule, min_bp });
							pfx.stack = push_frame(
								gss,
								pfx.stack,
								Frame::PrattWrap {
									node_rule: op.node_rule,
								},
							);
							push_role_frame(
								&mut pfx,
								gss,
								op.roles[1],
								Frame::PrattExpr {
									rule,
									min_bp: op.right_bp,
								},
							);
							push_role_frame(
								&mut pfx,
								gss,
								op.roles[0],
								Frame::Sym(Symbol::Terminal(op.terminal)),
							);
							let mut atm = fork.clone();
							atm.stack = push_frame(gss, atm.stack, Frame::PrattLed { rule, min_bp });
							push_pratt_atom(&mut atm, gss, spec.atom);
							return Step::Fork(vec![pfx, atm]);
						}
						(Some(op), false) => {
							fork.events.push_pratt_owner_start(op.node_rule);
							fork.stack = push_frame(gss, fork.stack, Frame::PrattLed { rule, min_bp });
							fork.stack = push_frame(
								gss,
								fork.stack,
								Frame::PrattWrap {
									node_rule: op.node_rule,
								},
							);
							push_role_frame(
								fork,
								gss,
								op.roles[1],
								Frame::PrattExpr {
									rule,
									min_bp: op.right_bp,
								},
							);
							push_role_frame(
								fork,
								gss,
								op.roles[0],
								Frame::Sym(Symbol::Terminal(op.terminal)),
							);
						}
						(None, _) => {
							if spec.atom.is_none() {
								return Step::Dead;
							}
							fork.stack = push_frame(gss, fork.stack, Frame::PrattLed { rule, min_bp });
							push_pratt_atom(fork, gss, spec.atom);
						}
					}
				}
				Some(Frame::PrattLed { rule, min_bp }) => {
					let spec = table
						.pratt_spec(rule)
						.expect("pratt frame names a pratt rule");
					let mode = fork.mode();
					let (tok, _, _) = look!(mode);
					let candidates_all = spec.led_candidates(tok, min_bp);
					// A led with a guard applies only when its predicate holds against the operator
					// token — e.g. a break-restricted postfix (`Not(Break)`) drops across a break, so
					// `a⏎++b` ends the climb at `a` and `++b` becomes a prefix increment. Evaluate
					// each candidate's guard (park-aware); leds with no guard always apply.
					let mut candidates: Vec<PrattLed> = Vec::with_capacity(candidates_all.len());
					for op in candidates_all {
						match op.guard.as_ref() {
							None => candidates.push(op.clone()),
							Some(guard) => match fork.eval_predicate(guard, bytes, frontier, token_id, mode) {
								Ok(true) => candidates.push(op.clone()),
								Ok(false) => {}
								Err(p) => return Step::Parked(p),
							},
						}
					}
					// A stop is a lower-precedence led on `tok` (`left_bp < min_bp`) whose guard
					// holds: it would bind at an outer climb level, so this level must be able to end.
					let mut has_stop = false;
					for op in &spec.led {
						if op.terminal != tok || op.left_bp >= min_bp {
							continue;
						}
						let holds = match op.guard.as_ref() {
							None => true,
							Some(guard) => match fork.eval_predicate(guard, bytes, frontier, token_id, mode) {
								Ok(holds) => holds,
								Err(p) => return Step::Parked(p),
							},
						};
						if holds {
							has_stop = true;
							break;
						}
					}
					let n = candidates.len();
					fork.stack = pop_frame(gss, fork.stack);
					if n == 0 {
						// No led binds: the climb level ends — close its marker.
						fork.events.push(Event::MarkerEnd);
						fork.markers_open -= 1;
					} else if n == 1 && !has_stop {
						push_led_frames(fork, gss, rule, min_bp, &candidates[0]);
					} else {
						let mut children = Vec::with_capacity(n + 1);
						for op in &candidates {
							let mut child = fork.clone();
							push_led_frames(&mut child, gss, rule, min_bp, op);
							children.push(child);
						}
						if has_stop {
							let mut stop = fork.clone();
							stop.events.push(Event::MarkerEnd); // the stop branch ends the level
							stop.markers_open -= 1;
							children.push(stop);
						}
						return Step::Fork(children);
					}
				}
				Some(Frame::PrattWrap { node_rule }) => {
					fork.stack = pop_frame(gss, fork.stack);
					// Wrap the level so far from its marker (relative), not an absolute event index.
					fork.events.push(Event::OpenAtMarker(node_rule));
					fork.events.push(Event::Close);
					fork.events.push_pratt_owner_end();
				}
				Some(Frame::MemberName { name }) => {
					let mode = fork.mode();
					let (tok, _, end) = look!(mode);
					let matched = if table.member_fallback(tok) == Some(name) {
						tok
					} else {
						name
					};
					if table.terminal_matches(tok, matched) {
						fork.stack = pop_frame(gss, fork.stack);
						fork.consume(end, mode, Some(name));
						dedup_or_dead!();
					} else {
						return Step::Dead;
					}
				}
				Some(Frame::OptionalIndexTail { rule, close, role }) => {
					let mode = fork.mode();
					let (tok, _, _) = look!(mode);
					fork.stack = pop_frame(gss, fork.stack);
					fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::Terminal(close)));
					if tok != close {
						fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::RoleEnd(role)));
						fork.stack = push_frame(gss, fork.stack, Frame::PrattExpr { rule, min_bp: 0 });
					} else {
						fork.events.push(Event::RoleEnd(role));
					}
				}
				Some(Frame::PrattArgs {
					rule,
					separator,
					close,
					role,
					expect_arg,
				}) => {
					let mode = fork.mode();
					let (tok, _, _) = look!(mode);
					fork.stack = pop_frame(gss, fork.stack);
					if tok == close {
						finish_role_frame(fork, gss, role);
						fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::Terminal(close)));
					} else if expect_arg {
						let next = Frame::PrattArgs {
							rule,
							separator,
							close,
							role,
							expect_arg: false,
						};
						fork.stack = push_frame(gss, fork.stack, next);
						fork.stack = push_frame(gss, fork.stack, Frame::PrattExpr { rule, min_bp: 0 });
					} else if tok == separator {
						let next = Frame::PrattArgs {
							rule,
							separator,
							close,
							role,
							expect_arg: true,
						};
						fork.stack = push_frame(gss, fork.stack, next);
						fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::Terminal(separator)));
					} else if tok == EOF {
						finish_role_frame(fork, gss, role);
						// The argument list never closed (`f(1`). Diagnose *here* rather than
						// dying: this arm has already popped its own frame, so a casualty would
						// reach recovery with only the enclosing `PrattWrap` on top and nothing
						// left to say the list was unterminated. Continuing with the frame
						// dropped closes the call node and keeps the tree balanced.
						fork.events.push(Event::Diagnostic(format!(
							"expected '{}'",
							table.terminal_names.get(close).map_or("?", String::as_str)
						)));
					} else {
						return Step::Dead;
					}
				}
			}
		}
	}

	/// Push the led-operator frames (trigger, tail, wrap, then a fresh `PrattLed` to keep climbing).
	fn push_led_frames<L: Language>(
		fork: &mut Fork<L>,
		gss: &mut StackGss,
		rule: usize,
		min_bp: u8,
		op: &PrattLed,
	) {
		macro_rules! push {
			($frame:expr) => {
				fork.stack = push_frame(gss, fork.stack, $frame)
			};
		}
		fork.events.push_pratt_owner_start(op.node_rule);
		push!(Frame::PrattLed { rule, min_bp });
		push!(Frame::PrattWrap {
			node_rule: op.node_rule,
		});
		let t = |sym| Frame::Sym(Symbol::Terminal(sym));
		match &op.form {
			LedForm::Infix => push_role_frame(
				fork,
				gss,
				op.roles[2],
				Frame::PrattExpr {
					rule,
					min_bp: op.right_bp,
				},
			),
			LedForm::Postfix => {}
			LedForm::Ternary { separator, mid } => {
				// The consequent uses its own pratt rule (a distinct middle-operand rule).
				push_role_frame(
					fork,
					gss,
					op.roles[2],
					Frame::PrattExpr {
						rule,
						min_bp: op.right_bp,
					},
				);
				push!(t(*separator));
				push_role_frame(
					fork,
					gss,
					op.roles[1],
					Frame::PrattExpr {
						rule: *mid,
						min_bp: 0,
					},
				);
			}
			LedForm::Index { close } => {
				push!(t(*close));
				push_role_frame(fork, gss, op.roles[1], Frame::PrattExpr { rule, min_bp: 0 });
			}
			LedForm::OptionalIndex { close } => {
				push!(Frame::OptionalIndexTail {
					rule,
					close: *close,
					role: op.roles[1],
				});
				push!(Frame::RoleCapture(op.roles[1]));
				push!(Frame::Sym(Symbol::RoleStart(op.roles[1])));
			}
			LedForm::Tail { rule: tail } => push_role_frame(
				fork,
				gss,
				op.roles[1],
				Frame::Sym(Symbol::NonTerminal(*tail)),
			),
			LedForm::Call { separator, close } => {
				push!(Frame::Sym(Symbol::RoleEnd(op.roles[1])));
				push!(Frame::PrattArgs {
					rule,
					separator: *separator,
					close: *close,
					role: op.roles[1],
					expect_arg: true,
				});
				push!(Frame::RoleCapture(op.roles[1]));
				push!(Frame::Sym(Symbol::RoleStart(op.roles[1])));
			}
			LedForm::Member { name } => {
				push_role_frame(fork, gss, op.roles[1], Frame::MemberName { name: *name });
			}
			LedForm::InfixSeq { tail } => {
				push_role_frame(
					fork,
					gss,
					op.roles[op.roles.len() - 1],
					Frame::PrattExpr {
						rule,
						min_bp: op.right_bp,
					},
				);
				// Consume the tail tokens in order after the trigger (pushed reversed onto the stack).
				for &tok in tail.iter().rev() {
					push!(t(tok));
				}
			}
		}
		push!(t(op.terminal));
	}

	fn push_role_frame<L: Language>(fork: &mut Fork<L>, gss: &mut StackGss, role: u32, frame: Frame) {
		fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::RoleEnd(role)));
		fork.stack = push_frame(gss, fork.stack, frame);
		fork.stack = push_frame(gss, fork.stack, Frame::RoleCapture(role));
		fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::RoleStart(role)));
	}

	fn finish_role_frame<L: Language>(fork: &mut Fork<L>, gss: &StackGss, role: u32) {
		debug_assert!(
			matches!(top_frame(gss, fork.stack), Some(Frame::Sym(Symbol::RoleEnd(opened))) if opened == role),
			"Pratt collection region must end before its closing delimiter"
		);
		fork.stack = pop_frame(gss, fork.stack);
		fork.events.push(Event::RoleEnd(role));
	}

	/// Push the atom symbol of a Pratt rule.
	fn push_pratt_atom<L: Language>(fork: &mut Fork<L>, gss: &mut StackGss, atom: Option<PrattAtom>) {
		match atom {
			Some(PrattAtom::Terminal(tt)) => {
				fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::Terminal(tt)))
			}
			Some(PrattAtom::Rule(rr)) => {
				fork.stack = push_frame(gss, fork.stack, Frame::Sym(Symbol::NonTerminal(rr)))
			}
			None => {}
		}
	}

	/// Seed the body of `a` on top of the shared call node (already `fork.stack`, carrying the
	/// `Close(a)` payload): emit `Open(a)?`, push `a`'s lex mode, and push the production symbols.
	/// It does **not** push a separate `Close` frame — the call node *is* the `Close`, so popping the
	/// body back down to it triggers the shared pop fan-out.
	fn expand_body<L: Language>(
		fork: &mut Fork<L>,
		gss: &mut StackGss,
		table: &ParseTable,
		a: usize,
		prod: &[Symbol],
	) {
		if !table.is_transparent(a) {
			fork.events.push(Event::Open(a));
		}
		fork.modes.push(table.lex_mode_or(a, fork.mode()));
		for sym in prod.iter().rev() {
			fork.stack = push_frame(gss, fork.stack, Frame::Sym(*sym));
		}
	}

	/// One error-recovery step on a furthest-progress casualty so forking can resume — the
	/// byte-machine analogue of `recover_thread`. A missing expected terminal is *inserted* (when
	/// anchored or at EOF); else the unexpected token is *wrapped* in an error node and skipped; at
	/// EOF the top frame is drained. Always makes progress (advances `pos` or removes a frame).
	/// Recovery reveals all bytes (no lockstep racing), so `lookahead` never parks.
	fn recover_step<L, FromKind>(
		fork: &mut Fork<L>,
		gss: &mut StackGss,
		table: &ParseTable,
		bytes: &[u8],
		token_id: &FromKind,
	) where
		L: Language,
		FromKind: Fn(L::TokenKind) -> usize,
	{
		let mode = fork.mode();
		let (current, _, end) = fork
			.lookahead(mode, bytes, bytes.len(), token_id)
			.expect("recovery reveals all bytes, so never parks");

		// An expected terminal still on top: insert it when an ancestor anchors the current token.
		if let Some(Frame::Sym(Symbol::Terminal(_) | Symbol::NameSlot(_))) = top_frame(gss, fork.stack)
		{
			let parent = pop_frame(gss, fork.stack);
			if current == EOF || is_anchor(gss, table, parent, current) {
				fork.stack = parent;
				fork
					.events
					.push(Event::Diagnostic("missing token".to_owned()));
				return;
			}
		}

		if current == EOF {
			// No input left: drain the top frame, keeping the tree balanced.
			match top_frame(gss, fork.stack) {
				Some(Frame::Close(rule)) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.modes.pop();
					if !table.is_transparent(rule) {
						fork.events.push(Event::Close);
					}
				}
				Some(Frame::PrattWrap { node_rule }) => {
					fork.stack = pop_frame(gss, fork.stack);
					if fork.markers_open > 0 {
						fork.events.push(Event::OpenAtMarker(node_rule));
						fork.events.push(Event::Close);
						fork.events.push_pratt_owner_end();
					}
				}
				// An *obligation* the grammar still had when the input ran out: a member name,
				// or a sub-rule (an operand's atom) never entered. Draining these silently is
				// what let `1 +` report a successful parse — the tree stayed lossless, but
				// nothing recorded that the expression was truncated.
				//
				// Only frames that *survive* to recovery can be caught here. An arm that pops
				// itself before failing (`PrattArgs`) has to diagnose at the point of decision
				// instead — see its step arm.
				//
				// `PrattLed` (the climb simply ended), `PrattClose` (a shared-call return
				// marker) and `OptionalIndexTail` (which re-pushes its close as a terminal frame, caught
				// by the arm above) are not obligations, and fall through to the silent drain.
				Some(Frame::MemberName { name }) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.events.push(Event::Diagnostic(format!(
						"expected '{}'",
						table.terminal_names.get(name).map_or("?", String::as_str)
					)));
				}
				Some(Frame::Sym(Symbol::NonTerminal(rule))) => {
					fork.stack = pop_frame(gss, fork.stack);
					fork.events.push(Event::Diagnostic(format!(
						"incomplete '{}'",
						table.rule_names.get(rule).map_or("?", String::as_str)
					)));
				}
				Some(_) => fork.stack = pop_frame(gss, fork.stack), // drop an incomplete frame
				None => {}
			}
			return;
		}

		// Wrap the unexpected token in an error node and skip it.
		fork.events.push(Event::OpenError);
		fork.events.push(Event::Advance { mode, rekind: None });
		fork.events.push(Event::Close);
		fork
			.events
			.push(Event::Diagnostic("unexpected token".to_owned()));
		fork.pos = end;
		fork.pending = None;
	}

	let mut gss: StackGss = Gss::new();
	let mut seen: HashMap<(NodeId, usize), Rank> = HashMap::new();
	// Shared-call bookkeeping (the proper-GSS pop fan-out): each caller's continuation state, the
	// completions recorded per call node (for late callers), and where each call node's body delta
	// begins in the first caller's events/rank.
	let mut edge_state: HashMap<(NodeId, NodeId), CallerCont> = HashMap::new();
	let mut pops: HashMap<NodeId, Vec<Completion>> = HashMap::new();
	let mut call_base: HashMap<NodeId, (EventLog, usize, NodeId)> = HashMap::new();
	let seed = Fork::<L> {
		// The root inherits the default mode (0) when unpinned — the stack starts empty.
		lexer: ByteLexer::new(bytes, 0, table.lex_mode_or(start, 0)),
		pos: 0,
		pending: None,
		look_mode: None,
		look_breaking: false,
		modes: ModeStack::default(),
		stack: push_frame(&mut gss, ROOT, Frame::Sym(Symbol::NonTerminal(start))),
		markers_open: 0,
		events: EventLog::default(),
		parked_at: 0,
		rank: Rank::default(),
	};
	claim(&mut seen, (seed.stack, 0), &seed.rank);

	// Priority-ordered work set: forks are processed lexicographically-smallest-rank first, so
	// the dedup keeps the highest-priority survivor and the first `Accept` is the highest-priority
	// complete reading (the canonical disambiguation — see [`Fork::rank`]).
	let mut work: BinaryHeap<Ranked<L>> = BinaryHeap::from([Ranked(seed)]);
	let mut parked: Vec<Fork<L>> = Vec::new();
	let mut frontier = 0usize;

	// Resilient recovery: the furthest-progress readings that *failed* (not merged), kept so that
	// — if nothing parses cleanly — we recover them instead of giving up (the same idea as the
	// token driver, which killed the error cascade). Bounded by `MAX_RECOVERIES`.
	let mut casualties: Vec<Fork<L>> = Vec::new();
	let mut casualty_pos = 0usize;
	let mut recoveries = 0usize;
	// The furthest-progress casualty seen across *all* recovery rounds — the seed for the terminal
	// drain that guarantees a lossless tree when ordinary recovery can't reach `Accept` in budget.
	let mut fallback: Option<Fork<L>> = None;
	const MAX_RECOVERIES: usize = 1000;

	// Add a freshly-forked child, deduping against configs already reached this run (merge).
	macro_rules! add_child {
		($work:expr, $child:expr) => {{
			let child = $child;
			if claim(&mut seen, (child.stack, child.pos), &child.rank) {
				$work.push(Ranked(child));
			}
		}};
	}

	loop {
		while let Some(Ranked(mut fork)) = work.pop() {
			// Lazy deletion: a strictly higher-priority reading may have re-claimed this fork's config
			// after it was queued (see [`claim`]); the stale, lower-priority entry is skipped here.
			if let Some(best) = seen.get(&(fork.stack, fork.pos))
				&& *best < fork.rank
			{
				continue;
			}
			match step_fork(
				&mut fork,
				&mut gss,
				&mut seen,
				&mut edge_state,
				&mut pops,
				&mut call_base,
				table,
				bytes,
				frontier,
				token_id,
			) {
				Step::Parked(p) => {
					fork.parked_at = p;
					parked.push(fork);
				}
				Step::Accept => return Some(fork.events.collect()),
				Step::Merged => {} // dropped (merged, or suspended at a shared call)
				Step::Spawn(children) => {
					// Pop fan-out / late-caller resumes: rank already final, add without indexing.
					for child in children {
						add_child!(work, child);
					}
				}
				Step::Dead => {
					// Keep the furthest-progress casualties (ties preserve priority order).
					match fork.pos.cmp(&casualty_pos) {
						std::cmp::Ordering::Greater => {
							casualty_pos = fork.pos;
							casualties.clear();
							casualties.push(fork);
						}
						std::cmp::Ordering::Equal => casualties.push(fork),
						std::cmp::Ordering::Less => {}
					}
				}
				Step::Fork(children) => {
					// Children come highest-priority-first; extend each one's rank with its branch
					// index so the priority order is preserved through scheduling and dedup.
					for (i, mut child) in children.into_iter().enumerate() {
						child.rank.push(i as u32);
						add_child!(work, child);
					}
				}
			}
		}
		if !parked.is_empty() {
			// Reveal one more byte (the per-byte lockstep), waking forks waiting for it.
			frontier += 1;
			let mut still = Vec::new();
			for fork in parked.drain(..) {
				if fork.parked_at < frontier {
					work.push(Ranked(fork));
				} else {
					still.push(fork);
				}
			}
			parked = still;
			continue;
		}
		// No live reading. Remember the furthest-progress casualty across *all* rounds as the
		// terminal-drain seed (the per-round `casualties` is taken each round, so the running best
		// would otherwise be lost). The first casualty is the highest-priority one at `casualty_pos`.
		if let Some(best) = casualties.first()
			&& fallback.as_ref().is_none_or(|f| best.pos >= f.pos)
		{
			fallback = Some(best.clone());
		}
		// No casualty to recover, or the recovery budget is spent: rather than give up (a `None` that
		// drops everything past the failure to a 1-token stub — a lossless-guarantee violation), do a
		// **terminal drain** of the furthest-progress reading: absorb the remaining bytes as error
		// tokens and close every open frame, so the whole input is still covered losslessly.
		// `recover_step` already makes guaranteed progress (advances `pos` or removes a frame), so
		// looping it to exhaustion terminates and yields a balanced, lossless tree.
		if casualties.is_empty() || recoveries >= MAX_RECOVERIES {
			let Some(mut fork) = fallback.take() else {
				return None; // nothing ever progressed (e.g. empty input) — defensive
			};
			let limit = bytes.len().saturating_mul(4) + 1024;
			let mut steps = 0;
			while top_frame(&gss, fork.stack).is_some() || fork.pos < bytes.len() {
				recover_step(&mut fork, &mut gss, table, bytes, token_id);
				steps += 1;
				if steps > limit {
					break; // defensive: `recover_step` always progresses, so this is unreachable
				}
			}
			return Some(fork.events.collect());
		}
		recoveries += 1;
		frontier = bytes.len(); // recovery reveals all bytes; the lockstep race is over
		casualty_pos = 0;
		for mut fork in std::mem::take(&mut casualties) {
			recover_step(&mut fork, &mut gss, table, bytes, token_id);
			work.push(Ranked(fork));
		}
	}
}

/// Keep an ordinary requested rule as the sole structural root of its winning event stream.
///
/// Recovery can make progress before the requested rule expands, leaving error nodes before its
/// `Open`, or after that rule has closed. Replay correctly preserves those nodes, but then has to
/// wrap the multiple top-level nodes in an `Error` root. Move only the requested rule's own
/// boundaries outward so the recovered content instead becomes its children. If the rule never
/// expanded, recovery has no boundaries to move, so synthesize a balanced pair around the stream.
///
/// Transparent rules deliberately emit a concrete category member or Pratt product as their root;
/// they have no entry-rule node to preserve and therefore bypass this normalization.
fn normalize_entry_events(
	mut events: Vec<ReplayEvent>,
	rule: usize,
	transparent: bool,
) -> Vec<ReplayEvent> {
	if transparent {
		return events;
	}

	let Some(open) = events
		.iter()
		.position(|event| matches!(event, ReplayEvent::Public(Event::Open(found)) if *found == rule))
	else {
		events.insert(0, Event::Open(rule).into());
		events.push(Event::Close.into());
		return events;
	};

	let mut depth = 1usize;
	let close = events[open + 1..]
		.iter()
		.position(|event| match event {
			ReplayEvent::Public(Event::Open(_) | Event::OpenError | Event::OpenAtMarker(_)) => {
				depth += 1;
				false
			}
			ReplayEvent::Public(Event::Close) => {
				depth -= 1;
				depth == 0
			}
			_ => false,
		})
		.map(|relative| open + 1 + relative)
		.expect("entry rule Open without a matching Close");

	if open == 0 && close == events.len() - 1 {
		return events;
	}

	let mut normalized = Vec::with_capacity(events.len());
	normalized.push(Event::Open(rule).into());
	normalized.extend(
		events
			.into_iter()
			.enumerate()
			.filter_map(|(index, event)| (index != open && index != close).then_some(event)),
	);
	normalized.push(Event::Close.into());
	normalized
}

/// Lex and parse `source` into a lossless green tree. This is **the** parser: the byte-level
/// lockstep machine forks only at the grammar's genuine conflicts and runs straight-line
/// elsewhere, so it serves conflict-free and conflict-bearing grammars alike. It always produces a
/// tree — when no reading consumes the whole input, resilient recovery keeps going (still
/// lossless). The winning reading's recorded [`Event`] stream is replayed into the interned tree
/// once (forks themselves carry only the cheap event log, never tree nodes).
pub fn parse<L, FromKind, ToKind>(
	table: &ParseTable,
	source: &str,
	token_id: FromKind,
	rule_kind: ToKind,
) -> (SyntaxTree<L>, Vec<crate::builder::Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize + Copy,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	let src = Source::from(source);
	// The terminal-drain recovery guarantees a winner for any input (`run` never returns `None`); the
	// empty-event replay is a defensive floor only.
	let bytes = source.as_bytes();
	let start = table.start();
	let events = run::<L, _>(table, bytes, &token_id, start).unwrap_or_default();
	let events = normalize_entry_events(events, start, table.is_transparent(start));
	crate::builder::replay(&src, table, &events, token_id, rule_kind, true)
}

/// Lex and parse `source` *as the rule `rule`*, returning its green node — the engine behind a
/// source-string edit (re-parse a replacement as the same rule the node came from, so it lexes in
/// that rule's mode context). Pair with [`Cursor::replace`](crate::Cursor::replace) to splice back
/// in; use [`ParseTable::rule_of_kind`] to recover `rule` from a node's kind.
pub fn parse_fragment<L, FromKind, ToKind>(
	table: &ParseTable,
	source: &str,
	rule: usize,
	token_id: FromKind,
	rule_kind: ToKind,
) -> (Node<L>, Vec<crate::builder::Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize + Copy,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	let (tree, diagnostics) = parse_fragment_impl(table, source, rule, token_id, rule_kind, false);
	(tree.root().clone(), diagnostics)
}

/// Parses a standalone rule while retaining its parser role-boundary sidecar.
///
/// Generated typed AST constructors use this form. Green-only callers can use
/// [`parse_fragment`] and deliberately discard the sidecar.
#[doc(hidden)]
pub fn parse_fragment_tree<L, FromKind, ToKind>(
	table: &ParseTable,
	source: &str,
	rule: usize,
	token_id: FromKind,
	rule_kind: ToKind,
) -> (SyntaxTree<L>, Vec<crate::builder::Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize + Copy,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	parse_fragment_impl(table, source, rule, token_id, rule_kind, true)
}

fn parse_fragment_impl<L, FromKind, ToKind>(
	table: &ParseTable,
	source: &str,
	rule: usize,
	token_id: FromKind,
	rule_kind: ToKind,
	retain_role_boundaries: bool,
) -> (SyntaxTree<L>, Vec<crate::builder::Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize + Copy,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	let src = Source::from(source);
	let events = run::<L, _>(table, source.as_bytes(), &token_id, rule).unwrap_or_default();
	let events = normalize_entry_events(events, rule, table.is_transparent(rule));
	crate::builder::replay(
		&src,
		table,
		&events,
		token_id,
		rule_kind,
		retain_role_boundaries,
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn events(items: impl IntoIterator<Item = Event>) -> Vec<ReplayEvent> {
		items.into_iter().map(ReplayEvent::Public).collect()
	}

	#[test]
	fn enclosed_entry_events_are_unchanged() {
		let valid = events([
			Event::Open(7),
			Event::Open(8),
			Event::Advance {
				mode: 2,
				rekind: Some(3),
			},
			Event::Close,
			Event::Close,
		]);
		assert_eq!(normalize_entry_events(valid.clone(), 7, false), valid);

		let empty = events([Event::Open(7), Event::Close]);
		assert_eq!(normalize_entry_events(empty.clone(), 7, false), empty);
	}

	#[test]
	fn entry_boundaries_move_around_leading_and_trailing_recovery() {
		let original = events([
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("leading".to_owned()),
			Event::Open(7),
			Event::Open(8),
			Event::Close,
			Event::Marker,
			Event::OpenAtMarker(9),
			Event::Close,
			Event::MarkerEnd,
			Event::Close,
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("trailing".to_owned()),
		]);
		let expected = events([
			Event::Open(7),
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("leading".to_owned()),
			Event::Open(8),
			Event::Close,
			Event::Marker,
			Event::OpenAtMarker(9),
			Event::Close,
			Event::MarkerEnd,
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("trailing".to_owned()),
			Event::Close,
		]);

		assert_eq!(normalize_entry_events(original, 7, false), expected);
	}

	#[test]
	fn unexpanded_entry_receives_balanced_boundaries() {
		let recovery = events([
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("unexpected token".to_owned()),
		]);
		let expected = events([
			Event::Open(7),
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
			Event::Diagnostic("unexpected token".to_owned()),
			Event::Close,
		]);

		assert_eq!(normalize_entry_events(recovery, 7, false), expected);
	}

	#[test]
	fn transparent_entry_events_are_unchanged() {
		let recovery = events([
			Event::OpenError,
			Event::Advance {
				mode: 0,
				rekind: None,
			},
			Event::Close,
		]);

		assert_eq!(normalize_entry_events(recovery.clone(), 7, true), recovery);
	}
}
