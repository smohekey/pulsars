use crate::{Cursor, Language};

/// The type-erased view of a node, with no `L` in sight.
///
/// A single read-only surface that works for *any* language, by speaking in string kinds and
/// byte offsets rather than a language's typed `SyntaxKind` / `TokenKind`. Code that must
/// handle trees from more than one grammar — or from a grammar not known at compile time —
/// works against `Box<dyn ErasedNode>` instead of being generic over `L`.
///
/// Erasure is *free*: any [`Cursor<L>`] is an `ErasedNode` via the blanket impl below, so a
/// language pays nothing for it and the code generator emits nothing.
pub trait ErasedNode {
	/// The string kind — a rule name (`"program"`) for a node, a terminal name
	/// (`"Word"`) for a token.
	fn kind(&self) -> &'static str;

	/// Whether this is a leaf token (vs. an interior syntax node).
	fn is_token(&self) -> bool;

	/// The absolute byte range `[start, end)` in the source.
	fn span(&self) -> (usize, usize);

	/// The source text under this node (lossless for an unmodified tree).
	fn text(&self) -> String;

	/// The number of children (0 for a token).
	fn child_count(&self) -> usize;

	/// The `i`th child, erased, or `None` if out of range.
	fn child(&self, i: usize) -> Option<Box<dyn ErasedNode>>;

	/// The parent, erased, or `None` at the root.
	fn parent(&self) -> Option<Box<dyn ErasedNode>>;
}

impl<L> ErasedNode for Cursor<L>
where
	L: Language + 'static,
{
	fn kind(&self) -> &'static str {
		Cursor::kind(self)
	}

	fn is_token(&self) -> bool {
		Cursor::is_token(self)
	}

	fn span(&self) -> (usize, usize) {
		Cursor::span(self)
	}

	fn text(&self) -> String {
		Cursor::text(self)
	}

	fn child_count(&self) -> usize {
		match self.green() {
			crate::Node::Syntax(syntax) => syntax.children().len(),
			crate::Node::Token(_) => 0,
		}
	}

	fn child(&self, i: usize) -> Option<Box<dyn ErasedNode>> {
		Cursor::child(self, i).map(|c| Box::new(c) as Box<dyn ErasedNode>)
	}

	fn parent(&self) -> Option<Box<dyn ErasedNode>> {
		Cursor::parent(self).map(|c| Box::new(c) as Box<dyn ErasedNode>)
	}
}
