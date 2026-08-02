use std::{collections::HashMap, rc::Rc};

use crate::{
	role_boundaries::{RoleBoundaries, RoleBoundary, RoleOwner},
	Cache, Event, Language, Node, ParseTable, Source, Syntax, SyntaxKind, SyntaxRoleId, SyntaxTree,
	Token, TokenKind, TokenReader, TriviaPolicy,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplayEvent {
	Public(Event),
	RoleCapture(u32),
	PrattOwnerStart(usize),
	PrattOwnerEnd,
}

impl From<Event> for ReplayEvent {
	fn from(event: Event) -> Self {
		Self::Public(event)
	}
}

struct EventNode {
	event: ReplayEvent,
	parent: Option<Rc<EventNode>>,
}

impl EventLog {
	pub(crate) fn push(&mut self, event: impl Into<ReplayEvent>) {
		self.push_replay(event.into());
	}

	pub(crate) fn push_role_capture(&mut self, role: u32) {
		self.push_replay(ReplayEvent::RoleCapture(role));
	}

	pub(crate) fn push_pratt_owner_start(&mut self, rule: usize) {
		self.push_replay(ReplayEvent::PrattOwnerStart(rule));
	}

	pub(crate) fn push_pratt_owner_end(&mut self) {
		self.push_replay(ReplayEvent::PrattOwnerEnd);
	}

	fn push_replay(&mut self, event: ReplayEvent) {
		self.tail = Some(Rc::new(EventNode {
			event,
			parent: self.tail.take(),
		}));
		self.len += 1;
	}

	/// Materialize the log in forward (emission) order. Called once, on the winning thread.
	pub(crate) fn collect(&self) -> Vec<ReplayEvent> {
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
	pub(crate) fn delta_since(&self, base: &EventLog) -> Vec<ReplayEvent> {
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
	track_roles: bool,
	children: Vec<Node<L>>,
	owner_children: Vec<RoleOwner>,
	/// Open nodes: where their children start, and their kind.
	nodes: Vec<OpenNode<L::SyntaxKind>>,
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
	significant_count: u32,
	owner_stack: Vec<usize>,
	owner_count: usize,
	open_roles: Vec<OpenRole>,
	role_boundaries: Vec<RoleBoundary>,
	role_boundary_index: HashMap<(usize, SyntaxRoleId), usize>,
}

struct OpenNode<K> {
	start: usize,
	kind: K,
	owner: Option<usize>,
	closes_owner: bool,
}

struct OpenRole {
	owner: usize,
	role: SyntaxRoleId,
	index: usize,
	/// Whether the first capture marker refined the region start.
	captured: bool,
	/// Whether a later capture marker refined the region end.
	end_refined: bool,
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
		track_roles: bool,
	) -> Self {
		Self {
			reader: TokenReader::new(source),
			cache: Cache::new(),
			trivia_policy,
			token_id,
			rule_kind,
			track_roles,
			children: Vec::new(),
			owner_children: Vec::new(),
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
			significant_count: 0,
			owner_stack: Vec::new(),
			owner_count: 0,
			open_roles: Vec::new(),
			role_boundaries: Vec::new(),
			role_boundary_index: HashMap::new(),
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
		if self.track_roles {
			self.owner_children.push(RoleOwner::Token);
		}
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

		let (root, owner_root) = if self.children.len() == 1 {
			(
				self.children.pop().expect("len == 1"),
				self
					.track_roles
					.then(|| self.owner_children.pop().expect("owner len == 1")),
			)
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
			let owner_root = if self.track_roles {
				let mut owners = std::mem::take(&mut self.owner_children);
				let RoleOwner::Syntax {
					owner,
					children: mut owner_children,
				} = owners.remove(0)
				else {
					unreachable!("syntax root has syntax ownership")
				};
				owner_children.extend(owners);
				Some(RoleOwner::Syntax {
					owner,
					children: owner_children,
				})
			} else {
				None
			};
			(Syntax::new(kind, children.into_iter()).into(), owner_root)
		} else {
			// Content the top rule didn't enclose: wrap it so nothing is lost.
			let kind = <L::SyntaxKind as SyntaxKind>::error();
			let len = self.children.len();
			let syntax = self.cache.syntax(kind, &mut self.children, 0..len);
			(
				syntax.into(),
				self.track_roles.then(|| RoleOwner::Syntax {
					owner: None,
					children: std::mem::take(&mut self.owner_children),
				}),
			)
		};
		let role_boundaries = owner_root.map_or_else(RoleBoundaries::default, |owner_root| {
			RoleBoundaries::new(self.role_boundaries, owner_root)
		});

		(
			SyntaxTree::with_role_boundaries(root, role_boundaries),
			self.diagnostics,
		)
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

	fn start_owner(&mut self, roles: &[u32]) -> Option<usize> {
		if !self.track_roles {
			return None;
		}
		let owner = self.owner_count;
		self.owner_count += 1;
		self.owner_stack.push(owner);
		for &role in roles {
			let role = SyntaxRoleId::new(role);
			let index = self.role_boundaries.len();
			self.role_boundaries.push(RoleBoundary {
				owner,
				role,
				start: self.significant_count,
				end: self.significant_count,
			});
			let previous = self.role_boundary_index.insert((owner, role), index);
			debug_assert!(previous.is_none(), "duplicate role in one rule layout");
		}
		Some(owner)
	}

	fn end_owner(&mut self, owner: usize) {
		while self
			.open_roles
			.last()
			.is_some_and(|role| role.owner == owner)
		{
			let open = self.open_roles.pop().expect("checked above");
			if open.captured && !open.end_refined {
				self.role_boundaries[open.index].end = self.significant_count;
			}
		}
		let opened = self.owner_stack.pop().expect("owner end without start");
		debug_assert_eq!(opened, owner, "syntax role owners must nest");
	}

	fn open(&mut self, rule: usize, roles: &[u32]) {
		let kind = (self.rule_kind)(rule);
		let owner = self.start_owner(roles);
		self.nodes.push(OpenNode {
			start: self.children.len(),
			kind,
			owner,
			closes_owner: owner.is_some(),
		});
	}

	fn checkpoint(&self) -> usize {
		self.children.len()
	}

	fn open_at(&mut self, at: usize, rule: usize) {
		// Same as `open`, but the node starts at an earlier mark so `close` will
		// enclose the children emitted since then (the operand parsed before the
		// operator was seen). `close` already folds `children[start..len]`.
		let kind = (self.rule_kind)(rule);
		self.nodes.push(OpenNode {
			start: at,
			kind,
			owner: self
				.track_roles
				.then(|| self.owner_stack.last().copied())
				.flatten(),
			closes_owner: false,
		});
	}

	fn open_error(&mut self) {
		let kind = <L::SyntaxKind as SyntaxKind>::error();
		self.nodes.push(OpenNode {
			start: self.children.len(),
			kind,
			owner: None,
			closes_owner: false,
		});
	}

	fn pratt_owner_start(&mut self, roles: &[u32]) {
		let _ = self.start_owner(roles);
	}

	fn pratt_owner_end(&mut self) {
		if !self.track_roles {
			return;
		}
		let owner = *self
			.owner_stack
			.last()
			.expect("Pratt owner end without start");
		self.end_owner(owner);
	}

	fn advance(&mut self) {
		// The parser always peeks before advancing, so the pending token is
		// current. Place it; the next token is lexed lazily on the following
		// peek, in whatever mode the parser has moved into by then.
		self.place_pending();
		if self.track_roles {
			self.significant_count = self
				.significant_count
				.checked_add(1)
				.expect("syntax input exceeds u32 significant tokens");
		}
		self.lexed = false;
		self.boundary_divided = false;
	}

	fn role_start(&mut self, role: u32) {
		if !self.track_roles {
			return;
		}
		let owner = *self
			.owner_stack
			.last()
			.expect("RoleStart without a syntax owner");
		let role = SyntaxRoleId::new(role);
		let index = if let Some(&index) = self.role_boundary_index.get(&(owner, role)) {
			let boundary = &mut self.role_boundaries[index];
			boundary.start = self.significant_count;
			boundary.end = self.significant_count;
			index
		} else {
			let index = self.role_boundaries.len();
			self.role_boundaries.push(RoleBoundary {
				owner,
				role,
				start: self.significant_count,
				end: self.significant_count,
			});
			self.role_boundary_index.insert((owner, role), index);
			index
		};
		self.open_roles.push(OpenRole {
			owner,
			role,
			index,
			captured: false,
			end_refined: false,
		});
	}

	fn role_capture(&mut self, role: u32) {
		if !self.track_roles {
			return;
		}
		let role = SyntaxRoleId::new(role);
		let open = self
			.open_roles
			.iter_mut()
			.rev()
			.find(|open| open.role == role)
			.expect("RoleCapture without RoleStart");
		let boundary = &mut self.role_boundaries[open.index];
		if open.captured {
			boundary.end = self.significant_count;
			open.end_refined = true;
		} else {
			boundary.start = self.significant_count;
			boundary.end = self.significant_count;
			open.captured = true;
		}
	}

	fn role_end(&mut self, role: u32) {
		if !self.track_roles {
			return;
		}
		let role = SyntaxRoleId::new(role);
		let open = self.open_roles.pop().expect("RoleEnd without RoleStart");
		debug_assert_eq!(open.role, role, "grammar role events must nest");
		debug_assert_eq!(
			open.owner,
			self.owner_stack.last().copied().unwrap_or(open.owner),
			"grammar role must end in its owning syntax node"
		);
		if open.captured && !open.end_refined {
			self.role_boundaries[open.index].end = self.significant_count;
		}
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
		let spans_source = self.nodes.last().is_some_and(|node| {
			self.children[node.start..]
				.iter()
				.any(|child| child.width() > 0)
		});
		if spans_source {
			self.place_trailing_trivia(next_mode);
		}
		let OpenNode {
			start,
			kind,
			owner,
			closes_owner,
		} = self.nodes.pop().expect("close without a matching open");
		let len = self.children.len();
		let owner_children = self
			.track_roles
			.then(|| self.owner_children.drain(start..len).collect());
		let syntax = self.cache.syntax(kind, &mut self.children, start..len);
		self.children.push(syntax.into());
		if let Some(children) = owner_children {
			self
				.owner_children
				.push(RoleOwner::Syntax { owner, children });
		}
		if closes_owner {
			self.end_owner(owner.expect("ordinary syntax node owns its boundary region"));
		}
	}

	/// Place the share of the pending trivia that belongs to the node about to close.
	///
	/// Runs before every `close`, the only point where "preceding node" and "following
	/// node" are both determined.
	fn place_trailing_trivia(&mut self, next_mode: usize) {
		if self.boundary_divided {
			// A nested close already divided this run. It left the remainder for the *next* node
			// deliberately, and an ancestor closing at the same point must not drain it — that put
			// the indentation after a break inside the outer node instead of leading the sibling.
			return;
		}
		let trailing = matches!(self.trivia_policy, TriviaPolicy::Trailing);

		let before = self.diagnostic_offset;
		// The run is only known once the next significant token has been lexed, and it must
		// be lexed in the mode that token will use.
		self.ensure_lexed(next_mode);

		// A breaking token divides the run wherever it falls: everything up to and including it
		// trails the closing node, and the remainder leads the following one. The break is the
		// grammar's — a trivia kind tagged `breaking` — so no byte of the token is inspected, and
		// no token is ever split (a break arrives as its own token). With no breaking token, the
		// whole run goes whichever way the direction says.
		let break_at = self
			.leading
			.iter()
			.position(|token| token.kind().is_breaking());

		match break_at {
			Some(at) => {
				for token in self.leading.drain(..=at).collect::<Vec<_>>() {
					self.place(token);
				}
			}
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
/// token lexes identically), and `OpenAtMarker` wraps a node back to the most recent open
/// `Marker` on the replay-local marker stack.
pub(crate) fn replay<L, FromKind, ToKind>(
	source: &Source,
	table: &ParseTable,
	events: &[ReplayEvent],
	token_id: FromKind,
	rule_kind: ToKind,
	retain_role_boundaries: bool,
) -> (SyntaxTree<L>, Vec<Diagnostic>)
where
	L: Language,
	FromKind: Fn(L::TokenKind) -> usize,
	ToKind: Fn(usize) -> L::SyntaxKind,
{
	let mut driver = LexDriver::new(
		source,
		table.trivia_policy(),
		token_id,
		rule_kind,
		retain_role_boundaries && table.has_role_boundaries(),
	);
	// The precedence-climb marker stack: `Marker` pushes the current children checkpoint, an
	// `OpenAtMarker` wraps from the top one (without popping — a level wraps repeatedly as it
	// climbs left-associatively), and `MarkerEnd` pops.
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
			if let ReplayEvent::Public(Event::Advance { mode, .. }) = event {
				current = *mode;
			}
			modes[index] = current;
		}
		modes
	};

	for (index, event) in events.iter().enumerate() {
		match event {
			ReplayEvent::Public(Event::Open(rule)) => {
				driver.open(*rule, table.roles_for_rule(*rule));
			}
			ReplayEvent::Public(Event::Marker) => markers.push(driver.checkpoint()),
			ReplayEvent::Public(Event::OpenAtMarker(rule)) => {
				let at = *markers.last().expect("OpenAtMarker without an open Marker");
				driver.open_at(at, *rule);
			}
			ReplayEvent::Public(Event::MarkerEnd) => {
				markers.pop().expect("MarkerEnd without an open Marker");
			}
			ReplayEvent::Public(Event::OpenError) => driver.open_error(),
			ReplayEvent::Public(Event::RoleStart(role)) => driver.role_start(*role),
			ReplayEvent::RoleCapture(role) => driver.role_capture(*role),
			ReplayEvent::PrattOwnerStart(rule) => {
				driver.pratt_owner_start(table.roles_for_rule(*rule));
			}
			ReplayEvent::PrattOwnerEnd => driver.pratt_owner_end(),
			ReplayEvent::Public(Event::RoleEnd(role)) => driver.role_end(*role),
			ReplayEvent::Public(Event::Close) => driver.close(next_modes[index]),
			ReplayEvent::Public(Event::Advance { mode, rekind }) => {
				driver.peek(*mode);
				match rekind {
					Some(terminal) => driver.advance_as(*terminal),
					None => driver.advance(),
				}
			}
			ReplayEvent::Public(Event::Diagnostic(message)) => driver.error(message),
		}
	}
	driver.finish()
}

#[cfg(test)]
mod tests {
	use regex_automata::dfa::dense;

	use super::*;
	use crate::{SyntaxKind, TokenMode};

	struct TestLanguage;

	#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
	enum TestToken {
		Word,
		Error,
		Eof,
	}

	struct TestMode;

	impl TokenMode for TestMode {
		type Language = TestLanguage;

		fn dfa() -> &'static dense::DFA<&'static [u32]> {
			panic!("owner bookkeeping test does not lex")
		}

		fn to_kind(_: u32) -> TestToken {
			panic!("owner bookkeeping test does not lex")
		}
	}

	impl TokenKind for TestToken {
		type Language = TestLanguage;
		type DefaultMode = TestMode;

		fn eof() -> Self {
			Self::Eof
		}

		fn error() -> Self {
			Self::Error
		}

		fn name(&self) -> &'static str {
			match self {
				Self::Word => "word",
				Self::Error => "error",
				Self::Eof => "eof",
			}
		}
	}

	#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
	enum TestSyntax {
		Root,
		Error,
	}

	impl SyntaxKind for TestSyntax {
		type Language = TestLanguage;

		fn error() -> Self {
			Self::Error
		}

		fn name(&self) -> &'static str {
			match self {
				Self::Root => "root",
				Self::Error => "error",
			}
		}
	}

	impl Language for TestLanguage {
		type TokenKind = TestToken;
		type SyntaxKind = TestSyntax;
	}

	#[test]
	fn disabled_role_tracking_skips_parallel_owner_bookkeeping() {
		let source = Source::from("");
		let mut disabled = LexDriver::<TestLanguage, _, _>::new(
			&source,
			TriviaPolicy::Leading,
			|_: TestToken| 0,
			|_| TestSyntax::Root,
			false,
		);
		disabled.open(0, &[7]);
		disabled.role_start(7);
		disabled.place(Token::new(TestToken::Word, "a"));

		assert!(disabled.owner_children.is_empty());
		assert!(disabled.owner_stack.is_empty());
		assert!(disabled.open_roles.is_empty());
		assert!(disabled.role_boundaries.is_empty());
		assert!(disabled.role_boundary_index.is_empty());
		assert!(disabled
			.nodes
			.last()
			.is_some_and(|node| { node.owner.is_none() && !node.closes_owner }));

		let mut enabled = LexDriver::<TestLanguage, _, _>::new(
			&source,
			TriviaPolicy::Leading,
			|_: TestToken| 0,
			|_| TestSyntax::Root,
			true,
		);
		enabled.open(0, &[7]);
		enabled.place(Token::new(TestToken::Word, "a"));

		assert_eq!(enabled.owner_children.len(), 1);
		assert_eq!(enabled.owner_stack.len(), 1);
		assert_eq!(enabled.role_boundaries.len(), 1);
		assert_eq!(enabled.role_boundary_index.len(), 1);
		assert!(enabled
			.nodes
			.last()
			.is_some_and(|node| node.owner.is_some() && node.closes_owner));
	}
}
