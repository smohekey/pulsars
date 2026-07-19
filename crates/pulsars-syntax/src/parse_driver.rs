use crate::Event;

/// Drives the table's push-down automaton: it both *sources* the lookahead and
/// *sinks* the resulting tree structure, in one pass.
///
/// The PDA calls `peek` to decide, then one of `open` / `advance` / `close` /
/// `error`. `advance` consumes the current token (placing it) and moves to the
/// next. Calls form a balanced, lossless node stream — every token is consumed
/// by exactly one `advance` (inside a normal node or an error node).
///
/// Two impls: [`EventDriver`] walks a fixed id stream and records a flat [`Event`] log,
/// which is how a compiled table is tested without a lexer; `LexDriver` lexes on demand
/// and builds an interned tree.
///
/// Neither is the runtime parser any more. [`parse`](crate::parse) runs the forking
/// driver in `driver.rs` and then *replays* its event log through `LexDriver` — so
/// `LexDriver` is reached as an event sink, not by driving this PDA. The PDA itself
/// ([`ParseTable::drive`](crate::ParseTable::drive)) is superseded and test-only.
pub trait ParseDriver {
	/// The current lookahead terminal id, lexed in lexer `mode` (0 is the default
	/// mode), or `usize::MAX` at end of input. Re-lexes if `mode` differs from the
	/// last peek's mode; idempotent for a given mode until `advance`.
	fn peek(&mut self, mode: usize) -> usize;
	/// Whether a line terminator sits in the trivia before the current lookahead (lexed
	/// in `mode`). Used to evaluate `[no LineTerminator here]` assertions (ASI's
	/// restricted productions). Defaults to `false` for drivers without a real source.
	fn newline_before(&mut self, _mode: usize) -> bool {
		false
	}
	/// Begin a node for the rule at the given index.
	fn open(&mut self, rule: usize);
	/// A position marker for the *current* output point, to later wrap already-emitted
	/// output in a node opened retroactively (rust-analyzer's checkpoint/precede).
	/// Opaque: only ever passed back to [`open_at`](Self::open_at). This is what lets a
	/// precedence-climbing (Pratt) sub-parse wrap an operand it parsed *before* seeing
	/// the operator.
	fn checkpoint(&self) -> usize;
	/// Begin a node for `rule` whose children start at a previously taken
	/// [`checkpoint`](Self::checkpoint) — i.e. retroactively enclose the output emitted
	/// since that mark. Paired with a later [`close`](Self::close), LIFO, like `open`.
	fn open_at(&mut self, at: usize, rule: usize);
	/// Begin a structural error node wrapping skipped / unexpected tokens.
	fn open_error(&mut self);
	/// Consume the current token (place it) and move to the next.
	fn advance(&mut self);
	/// Like [`advance`](Self::advance), but record the placed token with the *kind* of
	/// terminal `terminal` rather than its lexed kind. Used to re-kind a contextual keyword
	/// accepted as its identifier fallback (`const from = 1`). Defaults to plain `advance`
	/// (drivers without a real token tree ignore the re-kind).
	fn advance_as(&mut self, _terminal: usize) {
		self.advance();
	}
	/// End the most recently opened node.
	fn close(&mut self);
	/// Record an out-of-band diagnostic at the current position.
	fn error(&mut self, message: &str);
}

/// A [`ParseDriver`] over a fixed id stream that records the flat [`Event`] log
/// — the backing for [`ParseTable::parse`](crate::ParseTable::parse), used to
/// test the table without a real lexer.
pub(crate) struct EventDriver {
	ids: Vec<usize>,
	pos: usize,
	pub events: Vec<Event>,
}

impl EventDriver {
	pub fn new(ids: Vec<usize>) -> Self {
		Self {
			ids,
			pos: 0,
			events: Vec::new(),
		}
	}
}

impl ParseDriver for EventDriver {
	fn peek(&mut self, _mode: usize) -> usize {
		self.ids.get(self.pos).copied().unwrap_or(usize::MAX)
	}

	fn open(&mut self, rule: usize) {
		self.events.push(Event::Open(rule));
	}

	fn checkpoint(&self) -> usize {
		self.events.len()
	}

	fn open_at(&mut self, at: usize, rule: usize) {
		// This driver builds a simple `Vec` (not a shared log), so it resolves the retroactive
		// open eagerly by inserting a plain `Open` before the output emitted since the mark —
		// keeping its stream free of `OpenAt`. (The forking path, which needs an append-only
		// log, emits `Event::OpenAt` instead.)
		self.events.insert(at, Event::Open(rule));
	}

	fn open_error(&mut self) {
		self.events.push(Event::OpenError);
	}

	fn advance(&mut self) {
		// The id-stream driver has no lexer, so mode is irrelevant — record 0.
		self.events.push(Event::Advance {
			mode: 0,
			rekind: None,
		});
		self.pos += 1;
	}

	fn advance_as(&mut self, terminal: usize) {
		self.events.push(Event::Advance {
			mode: 0,
			rekind: Some(terminal),
		});
		self.pos += 1;
	}

	fn close(&mut self) {
		self.events.push(Event::Close);
	}

	fn error(&mut self, message: &str) {
		self.events.push(Event::Diagnostic(message.to_owned()));
	}
}
