use std::{fmt, sync::Arc};

use crate::{Language, Node, Syntax, SyntaxKind, TokenKind};

/// A red cursor over the immutable green tree.
///
/// The green tree (`Syntax<L>` / `Token<L>` / `Node<L>`) is a shareable,
/// position-independent DAG: a node knows its kind, its width, and its children,
/// but not *where* it sits. A [`Cursor`] adds exactly that — a parent pointer, an
/// absolute byte offset, and an index within the parent — by wrapping a green
/// `Node` together with the path that reached it. It is the red layer of a
/// rowan-style tree.
///
/// A cursor is cheap to clone (one `Arc` bump) and its identity is
/// position-within-a-tree: reaching the same green node by the same path yields an
/// equivalent cursor. Because the green tree is a sum of `Token | Syntax`, a
/// cursor is *uniform* — there is no separate token cursor type. A cursor over a
/// token simply has no children and carries text; this mirrors the type-erased
/// (weak) WIT layer, where a single `node` resource is discriminated by its string
/// [`kind`](Cursor::kind).
pub struct Cursor<L>(Arc<CursorData<L>>)
where
	L: Language;

struct CursorData<L>
where
	L: Language,
{
	green: Node<L>,
	parent: Option<Cursor<L>>,
	index_in_parent: usize,
	offset: usize,
}

impl<L> Cursor<L>
where
	L: Language,
{
	/// The cursor at the root of a tree: offset 0, no parent.
	pub fn root(green: Node<L>) -> Self {
		Self(Arc::new(CursorData {
			green,
			parent: None,
			index_in_parent: 0,
			offset: 0,
		}))
	}

	/// The green node this cursor points at.
	pub fn green(&self) -> &Node<L> {
		&self.0.green
	}

	/// Whether this cursor points at a leaf token (vs. an interior syntax node).
	pub fn is_token(&self) -> bool {
		matches!(self.0.green, Node::Token(_))
	}

	/// The **typed** syntax kind of this node (`Some` for a syntax node, `None` for a
	/// token). The generated strong AST layer dispatches role resolution on this enum
	/// rather than the erased string [`kind`](Self::kind).
	pub fn syntax_kind(&self) -> Option<L::SyntaxKind> {
		match &self.0.green {
			Node::Syntax(syntax) => Some(syntax.kind()),
			Node::Token(_) => None,
		}
	}

	/// The type-erased, string kind of this node — a rule name like `"program"`
	/// for a syntax node, a terminal name like `"Word"` for a token. This is the
	/// kind the weak WIT layer exposes.
	pub fn kind(&self) -> &'static str {
		match &self.0.green {
			Node::Syntax(syntax) => syntax.kind().name(),
			Node::Token(token) => token.kind().name(),
		}
	}

	/// The absolute byte offset of this node from the start of the source.
	pub fn offset(&self) -> usize {
		self.0.offset
	}

	/// The byte width of this node (the sum of its tokens' lengths).
	pub fn width(&self) -> usize {
		self.0.green.width()
	}

	/// The absolute byte range `[start, end)` this node covers in the source.
	pub fn span(&self) -> (usize, usize) {
		(self.0.offset, self.0.offset + self.width())
	}

	/// The source text under this node, reconstructed by concatenating its tokens.
	/// For an unmodified tree this is exactly the original slice — losslessly.
	pub fn text(&self) -> String {
		let mut out = String::new();
		write_text(&self.0.green, &mut out);
		out
	}

	/// The parent cursor, or `None` at the root.
	pub fn parent(&self) -> Option<Cursor<L>> {
		self.0.parent.clone()
	}

	/// This node's index among its parent's children (0 at the root).
	pub fn index(&self) -> usize {
		self.0.index_in_parent
	}

	/// The child cursors, in order, each carrying its own absolute offset. A token
	/// cursor has none.
	pub fn children(&self) -> Vec<Cursor<L>> {
		let Node::Syntax(syntax) = &self.0.green else {
			return Vec::new();
		};

		let mut offset = self.0.offset;
		syntax
			.children()
			.iter()
			.enumerate()
			.map(|(index, green)| {
				let cursor = Self(Arc::new(CursorData {
					green: green.clone(),
					parent: Some(self.clone()),
					index_in_parent: index,
					offset,
				}));
				offset += green.width();
				cursor
			})
			.collect()
	}

	/// The `i`th child cursor, or `None` if out of range or this is a token.
	pub fn child(&self, i: usize) -> Option<Cursor<L>> {
		let Node::Syntax(syntax) = &self.0.green else {
			return None;
		};
		let children = syntax.children();
		if i >= children.len() {
			return None;
		}

		let offset = self.0.offset + children[..i].iter().map(Node::width).sum::<usize>();
		Some(Self(Arc::new(CursorData {
			green: children[i].clone(),
			parent: Some(self.clone()),
			index_in_parent: i,
			offset,
		})))
	}

	/// Replace the node at this cursor with `replacement`, returning a cursor at the
	/// root of the resulting tree.
	///
	/// Only the spine — this node's chain of ancestors — is rebuilt; every sibling
	/// subtree is reused by `Arc`, so it stays [`ptr_eq`](Node::ptr_eq) to its
	/// pre-edit self. The edit is therefore O(depth), and the green tree is
	/// persistent: the old root is untouched and remains valid. This is the
	/// structural core of re-intern-on-edit; the source-string-parsing public edit
	/// (`replace(source)`, which lexes a fragment in the right mode) layers on top.
	pub fn replace(&self, replacement: Node<L>) -> Cursor<L> {
		Cursor::root(self.rebuild_root(replacement))
	}

	/// Insert `child` at index `i` among this (syntax) node's children, returning a
	/// cursor at the root of the resulting tree. A no-op on a token cursor.
	pub fn insert_child(&self, i: usize, child: Node<L>) -> Cursor<L> {
		let Node::Syntax(syntax) = &self.0.green else {
			return Cursor::root(self.rebuild_root(self.0.green.clone()));
		};
		let mut children = syntax.children().to_vec();
		let i = i.min(children.len());
		children.insert(i, child);
		let rebuilt = Syntax::new(syntax.kind(), children.into_iter());
		Cursor::root(self.rebuild_root(Node::Syntax(rebuilt)))
	}

	/// Remove the child at index `i` from this (syntax) node, returning a cursor at
	/// the root of the resulting tree. A no-op if out of range or a token cursor.
	pub fn remove_child(&self, i: usize) -> Cursor<L> {
		let Node::Syntax(syntax) = &self.0.green else {
			return Cursor::root(self.rebuild_root(self.0.green.clone()));
		};
		if i >= syntax.children().len() {
			return Cursor::root(self.rebuild_root(self.0.green.clone()));
		}
		let mut children = syntax.children().to_vec();
		children.remove(i);
		let rebuilt = Syntax::new(syntax.kind(), children.into_iter());
		Cursor::root(self.rebuild_root(Node::Syntax(rebuilt)))
	}

	/// Rebuild the tree with this cursor's node swapped for `replacement`, returning
	/// the new root green node. Walks up the parent chain, rebuilding each ancestor
	/// with its one changed child and reusing the rest.
	fn rebuild_root(&self, replacement: Node<L>) -> Node<L> {
		match &self.0.parent {
			None => replacement,
			Some(parent) => {
				let Node::Syntax(syntax) = &parent.0.green else {
					unreachable!("a non-root cursor's parent is always a syntax node");
				};
				let mut children = syntax.children().to_vec();
				children[self.0.index_in_parent] = replacement;
				let rebuilt = Syntax::new(syntax.kind(), children.into_iter());
				parent.rebuild_root(Node::Syntax(rebuilt))
			}
		}
	}

	/// The next sibling under the same parent, or `None`.
	pub fn next_sibling(&self) -> Option<Cursor<L>> {
		self.0.parent.as_ref()?.child(self.0.index_in_parent + 1)
	}

	/// The previous sibling under the same parent, or `None`.
	pub fn prev_sibling(&self) -> Option<Cursor<L>> {
		let index = self.0.index_in_parent.checked_sub(1)?;
		self.0.parent.as_ref()?.child(index)
	}
}

fn write_text<L>(node: &Node<L>, out: &mut String)
where
	L: Language,
{
	match node {
		Node::Token(token) => out.push_str(token.value()),
		Node::Syntax(syntax) => {
			for child in syntax.children() {
				write_text(child, out);
			}
		}
	}
}

impl<L> Clone for Cursor<L>
where
	L: Language,
{
	fn clone(&self) -> Self {
		Self(self.0.clone())
	}
}

impl<L> fmt::Debug for Cursor<L>
where
	L: Language,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let (start, end) = self.span();
		f.debug_struct("Cursor")
			.field("kind", &self.kind())
			.field("span", &(start..end))
			.finish()
	}
}
