//! A mutable, handle-based view of a syntax tree.
//!
//! [`SyntaxEditor`] holds a green root plus a table of **stable handles**, each a
//! *path* of child indices from the root (decision 5: path + rebasing). A handle
//! survives edits to *other* parts of the tree: a `replace` preserves every path
//! (structure is unchanged), while `insert`/`remove` rebase the sibling indices
//! after the edit point and invalidate handles into a removed subtree. Reads
//! resolve a handle to a [`Cursor`]; edits re-parse source via
//! [`parse_fragment`](crate::parse_fragment) and splice through [`Cursor`] edits,
//! so unchanged subtrees keep their `Arc` identity.
//!
//! It is generic over the language, so one editor implementation serves every grammar.

use std::{
	ops::{Deref, DerefMut},
	sync::{Arc, RwLock},
};

use crate::{
	parse_fragment, role_boundaries::RoleBoundaries, Cursor, Language, Node, ParseTable,
	SyntaxRoleId, SyntaxTree, Token,
};

/// A stable handle into a [`SyntaxEditor`]'s tree. Cheap to copy; valid until the
/// tree is edited in a way that removes the node it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle(usize);

/// A mutable syntax tree addressed by stable [`Handle`]s.
pub struct SyntaxEditor<'t, L>
where
	L: Language,
{
	root: Node<L>,
	role_boundaries: RoleBoundaries,
	/// `paths[h.0]` is the green-child path from the root to handle `h`, or `None`
	/// once that node has been removed.
	paths: Vec<Option<Vec<usize>>>,
	table: &'t ParseTable,
	token_id: fn(L::TokenKind) -> usize,
	rule_kind: fn(usize) -> L::SyntaxKind,
}

/// Thread-safe shared ownership of one [`SyntaxEditor`].
///
/// Generated AST nodes clone this wrapper alongside their stable [`Handle`]. Immutable green
/// subtrees already share through `Arc`; this lock protects the editor's current root and mutable
/// handle table. The wrapper keeps the synchronization mechanism out of generated public types.
pub struct SharedEditor<'t, L>
where
	L: Language,
{
	inner: Arc<RwLock<SyntaxEditor<'t, L>>>,
}

impl<'t, L> SharedEditor<'t, L>
where
	L: Language,
{
	/// Wraps an editor for sharing between generated AST nodes and threads.
	#[must_use]
	pub fn new(editor: SyntaxEditor<'t, L>) -> Self {
		Self {
			inner: Arc::new(RwLock::new(editor)),
		}
	}

	/// Locks the editor for an operation that only reads its existing state.
	pub fn borrow(&self) -> impl Deref<Target = SyntaxEditor<'t, L>> + '_ {
		self.inner.read().expect("syntax editor lock poisoned")
	}

	/// Locks the editor for an operation that may modify its tree or handle table.
	pub fn borrow_mut(&self) -> impl DerefMut<Target = SyntaxEditor<'t, L>> + '_ {
		self.inner.write().expect("syntax editor lock poisoned")
	}
}

impl<L> Clone for SharedEditor<'_, L>
where
	L: Language,
{
	fn clone(&self) -> Self {
		Self {
			inner: self.inner.clone(),
		}
	}
}

impl<'t, L> SyntaxEditor<'t, L>
where
	L: Language,
{
	/// Wrap a parsed tree `root` for handle-based access. `table`/`token_id`/
	/// `rule_kind` are the language's compiled parts (for source-based edits).
	pub fn new(
		root: Node<L>,
		table: &'t ParseTable,
		token_id: fn(L::TokenKind) -> usize,
		rule_kind: fn(usize) -> L::SyntaxKind,
	) -> Self {
		Self {
			root,
			role_boundaries: RoleBoundaries::default(),
			paths: Vec::new(),
			table,
			token_id,
			rule_kind,
		}
	}

	/// Wraps a complete parsed tree, retaining its out-of-band role boundaries.
	#[must_use]
	pub fn from_tree(
		tree: SyntaxTree<L>,
		table: &'t ParseTable,
		token_id: fn(L::TokenKind) -> usize,
		rule_kind: fn(usize) -> L::SyntaxKind,
	) -> Self {
		let (root, role_boundaries) = tree.into_parts();
		Self {
			root,
			role_boundaries,
			paths: Vec::new(),
			table,
			token_id,
			rule_kind,
		}
	}

	/// The current green root (after any edits).
	pub fn root_node(&self) -> &Node<L> {
		&self.root
	}

	/// The full source text of the (edited) tree — lossless.
	pub fn text(&self) -> String {
		Cursor::root(self.root.clone()).text()
	}

	/// A handle to the root node.
	pub fn root_handle(&mut self) -> Handle {
		self.intern(Vec::new())
	}

	fn intern(&mut self, path: Vec<usize>) -> Handle {
		self.paths.push(Some(path));
		Handle(self.paths.len() - 1)
	}

	fn path(&self, handle: Handle) -> Option<&Vec<usize>> {
		self.paths.get(handle.0).and_then(|slot| slot.as_ref())
	}

	/// Resolve a handle to a position cursor in the current tree (`None` if stale).
	pub fn resolve(&self, handle: Handle) -> Option<Cursor<L>> {
		let path = self.path(handle)?;
		let mut cursor = Cursor::root(self.root.clone());
		for &index in path {
			cursor = cursor.child(index)?;
		}
		Some(cursor)
	}

	/// The node's erased string kind (`None` if stale).
	pub fn node_kind(&self, handle: Handle) -> Option<&'static str> {
		Some(self.resolve(handle)?.kind())
	}

	/// The node's **typed** syntax kind (`None` if stale or a token) — for the
	/// generated AST layer's enum-based role resolution.
	pub fn syntax_kind(&self, handle: Handle) -> Option<L::SyntaxKind> {
		self.resolve(handle)?.syntax_kind()
	}

	/// The node's source text (`None` if stale).
	pub fn node_text(&self, handle: Handle) -> Option<String> {
		Some(self.resolve(handle)?.text())
	}

	/// The node's absolute byte range `[start, end)` (`None` if stale).
	pub fn span(&self, handle: Handle) -> Option<(usize, usize)> {
		Some(self.resolve(handle)?.span())
	}

	/// Resolves one parser-recorded occurrence of a grammar role.
	#[doc(hidden)]
	#[must_use]
	pub fn role_boundary(
		&self,
		role: SyntaxRoleId,
		occurrence: usize,
	) -> Option<std::ops::Range<usize>> {
		self.role_boundaries.resolve(&self.root, role, occurrence)
	}

	/// Resolves the parser-recorded grammar-role boundary owned by `handle`.
	#[doc(hidden)]
	#[must_use]
	pub fn role_boundary_at(
		&self,
		handle: Handle,
		role: SyntaxRoleId,
	) -> Option<std::ops::Range<usize>> {
		self
			.role_boundaries
			.resolve_at(&self.root, self.path(handle)?, role)
	}

	/// How many (green) children the node has (0 for a token).
	pub fn child_count(&self, handle: Handle) -> Option<usize> {
		Some(self.resolve(handle)?.children().len())
	}

	/// Whether the node is a leaf token (vs. an interior syntax node) — the
	/// discriminant of the green `Node = Syntax | Token` sum.
	pub fn is_token(&self, handle: Handle) -> Option<bool> {
		Some(self.resolve(handle)?.is_token())
	}

	/// A handle to the `i`-th child (`None` if out of range or stale). Minted on
	/// demand.
	pub fn child(&mut self, handle: Handle, i: usize) -> Option<Handle> {
		let mut path = self.path(handle)?.clone();
		// Confirm the child exists in the current tree.
		self.resolve(handle)?.child(i)?;
		path.push(i);
		Some(self.intern(path))
	}

	/// A handle to the parent (`None` at the root or if stale).
	pub fn parent(&mut self, handle: Handle) -> Option<Handle> {
		let mut path = self.path(handle)?.clone();
		path.pop()?;
		Some(self.intern(path))
	}

	/// This node's index among its parent's children (`None` at the root/stale).
	pub fn index_in_parent(&self, handle: Handle) -> Option<usize> {
		self.path(handle)?.last().copied()
	}

	// ── Edits ──────────────────────────────────────────────────────────────────

	/// Replace the node at `handle` with `replacement`. Structure-preserving, so
	/// all handles stay valid (paths are unchanged). Returns false if stale.
	pub fn replace_with_node(&mut self, handle: Handle, replacement: Node<L>) -> bool {
		let Some(cursor) = self.resolve(handle) else {
			return false;
		};
		self.root = cursor.replace(replacement).green().clone();
		self.role_boundaries = RoleBoundaries::default();
		true
	}

	/// Replace the node at `handle` by re-parsing `source` *as the same rule* the
	/// node came from (mode-correct via [`parse_fragment`]). Only a syntax node
	/// (not a token) can be replaced this way. Returns false if stale or a token.
	pub fn replace_source(&mut self, handle: Handle, source: &str) -> bool {
		let Some(cursor) = self.resolve(handle) else {
			return false;
		};
		let Node::Syntax(syntax) = cursor.green() else {
			return false;
		};
		let Some(rule) = self.table.rule_of_kind(syntax.kind(), self.rule_kind) else {
			return false;
		};
		let (fragment, _diagnostics) =
			parse_fragment::<L, _, _>(self.table, source, rule, self.token_id, self.rule_kind);
		self.replace_with_node(handle, fragment)
	}

	/// Set a token's text, keeping its kind (e.g. renaming an identifier).
	/// Structure-preserving. Returns false if stale or the node is not a token.
	pub fn set_token_text(&mut self, handle: Handle, text: &str) -> bool {
		let Some(cursor) = self.resolve(handle) else {
			return false;
		};
		let Node::Token(token) = cursor.green() else {
			return false;
		};
		let replacement = Node::Token(Token::new(token.kind(), text));
		let role_boundaries = self.role_boundaries.clone();
		let replaced = self.replace_with_node(handle, replacement);
		if replaced {
			self.role_boundaries = role_boundaries;
		}
		replaced
	}

	/// Insert `child` at index `i` under `parent`, rebasing later siblings.
	/// Returns a handle to the inserted node (`None` if `parent` is stale).
	pub fn insert_child_node(&mut self, parent: Handle, i: usize, child: Node<L>) -> Option<Handle> {
		let parent_path = self.path(parent)?.clone();
		let cursor = self.resolve(parent)?;
		let i = i.min(cursor.children().len());
		self.root = cursor.insert_child(i, child).green().clone();
		self.role_boundaries = RoleBoundaries::default();
		self.rebase_insert(&parent_path, i);

		let mut path = parent_path;
		path.push(i);
		Some(self.intern(path))
	}

	/// Insert source parsed as a sibling at index `i` under `parent`. The rule to
	/// parse `source` as is inferred from an existing sibling (insert "like" the
	/// others — e.g. a new statement among statements). Returns the new node's
	/// handle, or `None` if `parent` is stale or has no syntax-node sibling to
	/// model on.
	pub fn insert_source(&mut self, parent: Handle, i: usize, source: &str) -> Option<Handle> {
		let cursor = self.resolve(parent)?;
		let count = cursor.children().len();
		// Model the new node's rule on the nearest *syntax-node* sibling, preferring
		// the one just before the insertion point. A naive `child(i)` would land on a
		// delimiter/brace token (which has no rule to parse `source` as) whenever we
		// insert at the end of a `{ … }` block or after the last list element.
		let sample = (0..count)
			.filter(|&j| cursor.child(j).is_some_and(|c| !c.is_token()))
			.min_by_key(|&j| if j <= i { (0u8, i - j) } else { (1u8, j - i) })?;
		let Node::Syntax(syntax) = cursor.child(sample)?.green().clone() else {
			return None;
		};
		let rule = self.table.rule_of_kind(syntax.kind(), self.rule_kind)?;
		let (fragment, _diagnostics) =
			parse_fragment::<L, _, _>(self.table, source, rule, self.token_id, self.rule_kind);
		self.insert_child_node(parent, i, fragment)
	}

	/// Remove the `i`-th child of `parent`. Handles into the removed subtree go
	/// stale; later siblings rebase. Returns false if out of range or stale.
	pub fn remove_child(&mut self, parent: Handle, i: usize) -> bool {
		let Some(parent_path) = self.path(parent).cloned() else {
			return false;
		};
		let Some(cursor) = self.resolve(parent) else {
			return false;
		};
		if i >= cursor.children().len() {
			return false;
		}
		self.root = cursor.remove_child(i).green().clone();
		self.role_boundaries = RoleBoundaries::default();
		self.rebase_remove(&parent_path, i);
		true
	}

	/// After inserting at `(parent_path, at)`, bump every handle whose path runs
	/// through that parent at a sibling position ≥ `at`.
	fn rebase_insert(&mut self, parent_path: &[usize], at: usize) {
		let depth = parent_path.len();
		for slot in self.paths.iter_mut().flatten() {
			if slot.len() > depth && slot[..depth] == *parent_path && slot[depth] >= at {
				slot[depth] += 1;
			}
		}
	}

	/// After removing `(parent_path, at)`, invalidate handles into the removed
	/// subtree and shift later siblings down.
	fn rebase_remove(&mut self, parent_path: &[usize], at: usize) {
		let depth = parent_path.len();
		for slot in self.paths.iter_mut() {
			let Some(path) = slot else { continue };
			if path.len() > depth && path[..depth] == *parent_path {
				if path[depth] == at {
					*slot = None; // into the removed subtree
				} else if path[depth] > at {
					path[depth] -= 1;
				}
			}
		}
	}
}
