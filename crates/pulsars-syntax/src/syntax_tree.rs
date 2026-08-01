use crate::{role_boundaries::RoleBoundaries, Cursor, Language, Node};

/// A parsed lossless syntax tree: the green root plus the means to walk it.
pub struct SyntaxTree<L>
where
	L: Language + ?Sized,
{
	root: Node<L>,
	pub(crate) role_boundaries: RoleBoundaries,
}

impl<L> SyntaxTree<L>
where
	L: Language + ?Sized,
{
	pub fn new(root: Node<L>) -> Self {
		Self {
			root,
			role_boundaries: RoleBoundaries::default(),
		}
	}

	pub(crate) fn with_role_boundaries(root: Node<L>, role_boundaries: RoleBoundaries) -> Self {
		Self {
			root,
			role_boundaries,
		}
	}

	pub(crate) fn into_parts(self) -> (Node<L>, RoleBoundaries) {
		(self.root, self.role_boundaries)
	}

	pub fn root(&self) -> &Node<L> {
		&self.root
	}

	/// A red [`Cursor`] at the root: a position-aware walk of the tree with parent
	/// pointers and absolute offsets, on top of the immutable green nodes.
	pub fn cursor(&self) -> Cursor<L>
	where
		L: Sized,
	{
		Cursor::root(self.root.clone())
	}

	/// Reconstruct the source by concatenating every token's text. For a tree
	/// built from unmodified input this is exactly the original source — the
	/// tree is lossless.
	pub fn text(&self) -> String {
		let mut out = String::new();
		write_text(&self.root, &mut out);
		out
	}
}

fn write_text<L>(node: &Node<L>, out: &mut String)
where
	L: Language + ?Sized,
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
