use std::rc::Rc;

/// The line terminators this crate recognises: LF, CR, and the Unicode LINE and PARAGRAPH
/// separators (ECMAScript §12.3 treats all four as line terminators, and the removed
/// `newline_before` did too). Kept in one place so break *detection* and the *split point*
/// cannot drift apart.
const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

use crate::{
	Cache, Event, Language, Node, Source, Syntax, SyntaxKind, SyntaxTree, Token, TokenKind,
	TokenReader, TriviaPolicy,
};

/// Lookahead id meaning "end of input" (matches the table's EOF sentinel).
const EOF: usize = usize::MAX;

/// An out-of-band diagnostic produced during parsing. The message lives here,
/// not in the tree, so error recovery does not perturb node identity / interning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
	/// Absolute byte offset near where the problem was reported.
	pub offset: usize,
	pub message: String,
}

/// An append-only, structurally-shared event log. A fork [`clone`](Clone::clone)s a thread in
/// O(1) — it bumps the shared tail's refcount instead of deep-copying the whole event vector,
/// which on large, heavily-forking inputs is the difference between linear and quadratic time.
/// Built head-first (each `push` conses a node onto the shared tail); [`collect`](Self::collect)
/// walks to the root and reverses into forward order once, for the winning reading's replay.
#[derive(Clone, Default)]
pub(crate) struct EventLog {
	tail: Option<Rc<EventNode>>,
	len: usize,
}

struct EventNode {
	event: Event,
	parent: Option<Rc<EventNode>>,
}

impl EventLog {
	pub(crate) fn push(&mut self, event: Event) {
		self.tail = Some(Rc::new(EventNode {
			event,
			parent: self.tail.take(),
		}));
		self.len += 1;
	}

	/// Materialize the log in forward (emission) order. Called once, on the winning thread.
	pub(crate) fn collect(&self) -> Vec<Event> {
		let mut events = Vec::with_capacity(self.len);
		let mut node = &self.tail;
		while let Some(n) = node {
			events.push(n.event.clone());
			node = &n.parent;
		}
		events.reverse();
		events
	}

	/// The events pushed since `base` was snapshotted, in forward order — **O(delta)**, not
	/// O(total). `base` must be an ancestor snapshot of `self`: every event pushed after the
	/// snapshot conses onto its shared tail, so walking parent links from the current tail reaches
	/// `base`'s tail cell (matched by `Rc` identity). This is the shared-call graft's hot path —
	/// the callee body's contribution past the caller's prefix — so it must not re-walk the whole
	/// log per pop. Falls back to the full log if `base` is not found (invariant violated), so a
	/// bug degrades to slow, never wrong.
	pub(crate) fn delta_since(&self, base: &EventLog) -> Vec<Event> {
		let mut out = Vec::with_capacity(self.len.saturating_sub(base.len));
		let mut node = &self.tail;
		while let Some(n) = node {
			if let Some(b) = &base.tail
				&& Rc::ptr_eq(n, b)
			{
				break;
			}
			out.push(n.event.clone());
			node = &n.parent;
		}
		out.reverse();
		out
	}
}

impl Drop for EventLog {
	/// Unlink the chain iteratively. The naive recursive drop (each `Rc<EventNode>` dropping
	/// its `parent`) recurses one frame per event and overflows the stack on a large log; here
	/// we walk down, dropping each node we solely own and stopping at the first still shared by
	/// a sibling thread (which will free the rest when it drops).
	fn drop(&mut self) {
		let mut node = self.tail.take();
		while let Some(rc) = node {
			match Rc::try_unwrap(rc) {
				Ok(mut inner) => node = inner.parent.take(),
				Err(_) => break,
			}
		}
	}
}

/// Lexes on demand and builds an interned green tree in
/// one pass.
///
/// Lexing is *lazy*: the next significant token (with its leading trivia) is
/// produced only when the parser peeks or advances, so the lexer can run in the
/// mode the parser is currently in (modes layer on top of this). Trivia attaches
/// as leading to the following token.
struct LexDriver<'src, L, FromKind, ToKind>
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	reader: TokenReader<'src, L>,
	cache: Cache<L>,
	/// How trivia at a node boundary is divided between the closing node and the next.
	trivia_policy: TriviaPolicy,
	token_id: FromKind,
	rule_kind: ToKind,
	children: Vec<Node<L>>,
	/// Open nodes: where their children start, and their kind.
	nodes: Vec<(usize, L::SyntaxKind)>,
	diagnostics: Vec<Diagnostic>,
	offset: usize,
	/// Leading trivia for the pending significant token (lexed on demand).
	leading: Vec<Token<L>>,
	/// The pending significant token (`None` once input is exhausted).
	lookahead: Option<Token<L>>,
	/// Whether `leading`/`lookahead` are current, or need (re)lexing.
	lexed: bool,
	/// Byte offset where the pending token starts, so we can rewind and re-lex
	/// it if the parser changes mode before consuming it.
	pending_start: usize,
	/// The lexer mode the pending token was lexed in.
	pending_mode: usize,
	/// Where a diagnostic replayed now should point. Tracks `offset` for ordinary
	/// placement, but boundary trivia does not move it: a close placing trailing trivia
	/// must not shift a diagnostic that follows it in the event stream onto later bytes —
	/// or, across a line break, onto the next line.
	diagnostic_offset: usize,
	/// Whether the run at the current boundary has already been divided by a close, so
	/// ancestors closing at the same point leave the remainder alone. Cleared once a
	/// significant token moves past the boundary.
	boundary_divided: bool,
}

impl<'src, L, FromKind, ToKind> LexDriver<'src, L, FromKind, ToKind>
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	fn new(
		source: &'src Source<'src>,
		trivia_policy: TriviaPolicy,
		token_id: FromKind,
		rule_kind: ToKind,
	) -> Self {
		Self {
			reader: TokenReader::new(source),
			cache: Cache::new(),
			trivia_policy,
			token_id,
			rule_kind,
			children: Vec::new(),
			nodes: Vec::new(),
			diagnostics: Vec::new(),
			offset: 0,
			leading: Vec::new(),
			lookahead: None,
			lexed: false,
			pending_start: 0,
			pending_mode: 0,
			diagnostic_offset: 0,
			boundary_divided: false,
		}
	}

	/// Lex the next significant token (and its leading trivia) in `mode`, if not
	/// already lexed in that mode. A mode change rewinds to the pending token's
	/// start and re-lexes — cheap, and the reason lexing is lazy.
	fn ensure_lexed(&mut self, mode: usize) {
		if self.lexed && self.pending_mode == mode {
			return;
		}
		if self.lexed {
			self.reader.set_offset(self.pending_start);
		} else {
			self.pending_start = self.reader.offset();
		}

		let mut trivia = Vec::new();
		let lookahead = loop {
			let next = self.reader.next_in_mode(mode, &mut self.cache);
			match next {
				Ok(Some(token)) => {
					if token.kind().is_trivia() {
						trivia.push(token);
					} else {
						break Some(token);
					}
				}
				// End of input, or a lexer hard-stop (DFA quit): treat as EOF.
				Ok(None) | Err(_) => break None,
			}
		};
		self.leading = trivia;
		self.lookahead = lookahead;
		self.pending_mode = mode;
		self.lexed = true;
	}

	fn place(&mut self, token: Token<L>) {
		self.offset += token.len();
		self.diagnostic_offset = self.offset;
		self.children.push(token.into());
	}

	/// Place the pending leading trivia and the significant token (if any).
	fn place_pending(&mut self) {
		for token in std::mem::take(&mut self.leading) {
			self.place(token);
		}
		if let Some(token) = self.lookahead.take() {
			self.place(token);
		}
	}

	fn finish(mut self) -> (SyntaxTree<L>, Vec<Diagnostic>) {
		// Place any trailing trivia / unconsumed token (e.g. an all-trivia input)
		// so nothing is lost.
		self.ensure_lexed(self.pending_mode);
		self.place_pending();

		let trailing_trivia_only = self.children.len() > 1
			&& matches!(self.children.first(), Some(Node::Syntax(_)))
			&& self.children[1..]
				.iter()
				.all(|n| matches!(n, Node::Token(_)));

		let root = if self.children.len() == 1 {
			self.children.pop().expect("len == 1")
		} else if trailing_trivia_only {
			// The top rule produced a single node followed only by trivia that had
			// no subsequent token to lead (end of input). Fold that trivia into the
			// root so the tree's root stays the grammar's start node, not an error
			// wrapper. Built directly (not interned): the root is unique anyway.
			let Some(Node::Syntax(root)) = self.children.first() else {
				unreachable!("checked by trailing_trivia_only");
			};
			let kind = root.kind();
			let children: Vec<Node<L>> = root
				.children()
				.iter()
				.cloned()
				.chain(self.children[1..].iter().cloned())
				.collect();
			Syntax::new(kind, children.into_iter()).into()
		} else {
			// Content the top rule didn't enclose: wrap it so nothing is lost.
			let kind = <L::SyntaxKind as SyntaxKind>::error();
			let len = self.children.len();
			let syntax = self.cache.syntax(kind, &mut self.children, 0..len);
			syntax.into()
		};

		(SyntaxTree::new(root), self.diagnostics)
	}
}

impl<L, FromKind, ToKind> LexDriver<'_, L, FromKind, ToKind>
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	fn peek(&mut self, mode: usize) -> usize {
		self.ensure_lexed(mode);
		match &self.lookahead {
			Some(token) => (self.token_id)(token.kind()),
			None => EOF,
		}
	}

	fn open(&mut self, rule: usize) {
		let kind = (self.rule_kind)(rule);
		self.nodes.push((self.children.len(), kind));
	}

	fn checkpoint(&self) -> usize {
		self.children.len()
	}

	fn open_at(&mut self, at: usize, rule: usize) {
		// Same as `open`, but the node starts at an earlier mark so `close` will
		// enclose the children emitted since then (the operand parsed before the
		// operator was seen). `close` already folds `children[start..len]`.
		let kind = (self.rule_kind)(rule);
		self.nodes.push((at, kind));
	}

	fn open_error(&mut self) {
		let kind = <L::SyntaxKind as SyntaxKind>::error();
		self.nodes.push((self.children.len(), kind));
	}

	fn advance(&mut self) {
		// The parser always peeks before advancing, so the pending token is
		// current. Place it; the next token is lexed lazily on the following
		// peek, in whatever mode the parser has moved into by then.
		self.place_pending();
		self.lexed = false;
		self.boundary_divided = false;
	}

	fn advance_as(&mut self, terminal: usize) {
		// Re-kind the pending significant token to `terminal`'s kind (same text), so a
		// contextual keyword accepted as its identifier fallback (`const from = 1`) is
		// recorded as an identifier rather than the keyword. Leading trivia is untouched.
		if let Some(token) = self.lookahead.take() {
			// Re-kinding is a refinement, not a requirement: a language that does not map
			// terminal ids (`from_terminal_id` at its `None` default — every hand-written
			// `#[derive(TokenKind)]` language without `#[terminal_id]`) simply keeps the
			// keyword kind. Less precise, still lossless, and reachable on *valid* input,
			// so it must not be an assertion.
			let kind =
				<L::TokenKind as TokenKind>::from_terminal_id(terminal).unwrap_or_else(|| token.kind());
			self.lookahead = Some(self.cache.token(kind, token.value()));
		}
		self.advance();
	}

	/// `next_mode` is the mode of the upcoming `Advance`, which the replay knows from the
	/// event stream. The run at this boundary has to be lexed the way the parser will
	/// actually read it — trivia can be mode-specific (`Terminal::in_modes`), so lexing it
	/// in the *previous* token's mode can classify it as significant, or consume bytes the
	/// parser recorded differently.
	fn close(&mut self, next_mode: usize) {
		// A node that closes without having spanned any source — a nullable rule whose
		// alternative was absent — has nothing for trivia to *trail*. Handing it the run
		// would give an absent construct a non-zero width and put the leading trivia of the
		// following token inside it, so the run stays with what comes next.
		//
		// The question is asked of the children it is about to enclose, not of `self.offset`:
		// a Pratt product opens *retroactively* at a checkpoint before its operand, so its
		// open replays at the offset where it closes and any offset comparison reads it as
		// empty. The width of what it encloses is the same question without the proxy.
		let spans_source = self
			.nodes
			.last()
			.is_some_and(|&(start, _)| self.children[start..].iter().any(|child| child.width() > 0));
		if spans_source {
			self.place_trailing_trivia(next_mode);
		}
		let (start, kind) = self.nodes.pop().expect("close without a matching open");
		let len = self.children.len();
		let syntax = self.cache.syntax(kind, &mut self.children, start..len);
		self.children.push(syntax.into());
	}

	/// Place the share of the pending trivia that belongs to the node about to close.
	///
	/// Runs before every `close`, the only point where "preceding node" and "following
	/// node" are both determined.
	fn place_trailing_trivia(&mut self, next_mode: usize) {
		let (trailing, split_at_newline) = match self.trivia_policy {
			TriviaPolicy::Leading { split_at_newline } => (false, split_at_newline),
			TriviaPolicy::Trailing { split_at_newline } => (true, split_at_newline),
		};
		if !trailing && !split_at_newline {
			return; // nothing can trail, so the run stays with the token that follows
		}
		if self.boundary_divided {
			// A nested close already divided this run. Under a splitting policy it left the
			// remainder for the *next* node deliberately, and an ancestor closing at the same
			// point must not drain it — that put the indentation after a line break inside the
			// outer node instead of leading the following sibling.
			return;
		}

		let before = self.diagnostic_offset;
		// The run is only known once the next significant token has been lexed, and it must
		// be lexed in the mode that token will use.
		self.ensure_lexed(next_mode);

		// The token holding the first line break, when a break is what divides the run.
		let break_at = split_at_newline
			.then(|| {
				self
					.leading
					.iter()
					.position(|token| token.value().contains(LINE_BREAKS))
			})
			.flatten();

		match break_at {
			// A break divides the run: everything before it trails whole, and the token
			// holding it is split.
			Some(at) => {
				for token in self.leading.drain(..at).collect::<Vec<_>>() {
					self.place(token);
				}
				self.place_through_break();
			}
			// Nothing divides the run, so it goes whichever way the base says.
			None if trailing => {
				for token in std::mem::take(&mut self.leading) {
					self.place(token);
				}
			}
			None => {}
		}

		self.boundary_divided = true;
		// Trivia moved into the closing node is tree structure, not parser progress.
		self.diagnostic_offset = before;

		// The placed trivia is now in the tree, so the pending run starts after it. Without
		// this, a `peek` in a different mode rewinds to `pending_start` and re-lexes what
		// was just placed, emitting it twice — a rule closing immediately before a token
		// from another mode turned `a ;` into `a  ;`. Re-lexing the *remainder* in the new
		// mode is correct and still wanted; re-lexing the placed part is not.
		self.pending_start = self.offset;
	}

	/// Split the leading token at its first line break: the break and everything before it
	/// is placed (trailing the closing node), the remainder goes back at the front of the
	/// run to lead the next node.
	///
	/// This is the one place a lexed token is divided, so the tree can hold trivia tokens
	/// the lexer would not emit as a single match. Concatenation is unchanged, so the
	/// source still round-trips.
	fn place_through_break(&mut self) {
		let token = self.leading.remove(0);
		let kind = token.kind();
		let text = token.value();

		let at = text
			.find(LINE_BREAKS)
			.expect("only called for a token holding a break");
		// Past the break itself — which may be several bytes, for U+2028 / U+2029.
		let mut end = at
			+ text[at..]
				.chars()
				.next()
				.expect("find returned a char boundary")
				.len_utf8();
		// `\r\n` is one break, not two.
		if text[at..].starts_with('\r') && text[end..].starts_with('\n') {
			end += 1;
		}

		let (through_break, rest) = text.split_at(end);
		// A `\r` at the very end of this token may have its `\n` in the *next* one — a comment
		// pattern like `//[^\n]*` swallows the `\r` and leaves the `\n` to begin the following
		// whitespace token. `\r\n` is one break, so it must not be divided across that seam.
		let dangling_cr = through_break.ends_with('\r');
		let through_break = self.cache.token(kind, through_break);
		if !rest.is_empty() {
			let rest = self.cache.token(kind, rest);
			self.leading.insert(0, rest);
		}
		self.place(through_break);

		if dangling_cr {
			self.place_leading_newline();
		}
	}

	/// Place a `\n` beginning the next trivia token, completing a `\r\n` whose halves were
	/// lexed as separate tokens. Does nothing if the next token does not start with one.
	fn place_leading_newline(&mut self) {
		if !matches!(self.leading.first(), Some(token) if token.value().starts_with('\n')) {
			return;
		}

		let token = self.leading.remove(0);
		let kind = token.kind();
		let (newline, rest) = token.value().split_at(1);
		let newline = self.cache.token(kind, newline);
		if !rest.is_empty() {
			let rest = self.cache.token(kind, rest);
			self.leading.insert(0, rest);
		}
		self.place(newline);
	}

	fn error(&mut self, message: &str) {
		self.diagnostics.push(Diagnostic {
			offset: self.diagnostic_offset,
			message: message.to_owned(),
		});
	}
}

/// Build a green tree by **replaying** a recorded [`Event`] stream against a fresh lexer —
/// the second half of the forking parser (the first half records the winning thread's
/// events). There is no table walk here: the events fully determine the structure, an
/// `Advance { mode, .. }` re-lexes its token in the recorded mode (so a mode-sensitive
/// token lexes identically), and `OpenAt(at, _)`'s event index is mapped to the children
/// checkpoint captured just before that event.
pub(crate) fn replay<L, FromKind, ToKind>(
	source: &Source,
	trivia_policy: TriviaPolicy,
	events: &[Event],
	token_id: FromKind,
	rule_kind: ToKind,
) -> (SyntaxTree<L>, Vec<Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	let mut driver = LexDriver::new(source, trivia_policy, token_id, rule_kind);
	// `child_cp[i]` is the children checkpoint just before event `i` is played, so an
	// `OpenAt(at, _)` (whose `at` is an event index) resolves to `child_cp[at]`.
	let mut child_cp: Vec<usize> = Vec::with_capacity(events.len());
	// The precedence-climb marker stack: `Marker` pushes the current children checkpoint, an
	// `OpenAtMarker` wraps from the top one (without popping — a level wraps repeatedly as it
	// climbs left-associatively), and `MarkerEnd` pops. The marker-relative alternative to
	// `OpenAt`'s absolute event index (see `Event::Marker`).
	let mut markers: Vec<usize> = Vec::new();

	// The mode of the next `Advance` at or after each event — the mode the trivia run at a
	// close will actually be read in, since trivia can be mode-specific. Computed once in a
	// reverse pass: rescanning the suffix at every close is quadratic in the number of
	// consecutive closes, which is exactly what a deeply nested tree unwinding at EOF is.
	// Past the last token there is no run left to divide, so mode 0 will do.
	let next_modes: Vec<usize> = {
		let mut modes = vec![0usize; events.len()];
		let mut current = 0usize;
		for (index, event) in events.iter().enumerate().rev() {
			if let Event::Advance { mode, .. } = event {
				current = *mode;
			}
			modes[index] = current;
		}
		modes
	};

	for (index, event) in events.iter().enumerate() {
		child_cp.push(driver.checkpoint());
		match event {
			Event::Open(rule) => driver.open(*rule),
			Event::OpenAt(at, rule) => driver.open_at(child_cp[*at], *rule),
			Event::Marker => markers.push(driver.checkpoint()),
			Event::OpenAtMarker(rule) => {
				let at = *markers.last().expect("OpenAtMarker without an open Marker");
				driver.open_at(at, *rule);
			}
			Event::MarkerEnd => {
				markers.pop().expect("MarkerEnd without an open Marker");
			}
			Event::OpenError => driver.open_error(),
			Event::Close => driver.close(next_modes[index]),
			Event::Advance { mode, rekind } => {
				driver.peek(*mode);
				match rekind {
					Some(terminal) => driver.advance_as(*terminal),
					None => driver.advance(),
				}
			}
			Event::Diagnostic(message) => driver.error(message),
		}
	}
	driver.finish()
}
