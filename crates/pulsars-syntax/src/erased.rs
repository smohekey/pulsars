use crate::{Cursor, Language};

/// The type-erased view of a node, with no `L` in sight.
///
/// This is the Rust side of the **weak** (general-purpose) WIT tier: a single
/// `node` surface that works for *any* language — built-in or plugin-provided —
/// by speaking in string kinds and byte offsets rather than a language's typed
/// `SyntaxKind` / `TokenKind`. A host serving the `node` WIT resource holds a
/// `Box<dyn ErasedNode>` as the resource's representation, so one set of resource
/// methods covers every grammar.
///
/// Erasure is *free*: any [`Cursor<L>`] is an `ErasedNode` via the blanket impl
/// below, so the grammar code-generator emits nothing for this tier. A language's
/// optional **strong**, typed WIT tier is generated separately and is not modelled
/// here.
pub trait ErasedNode {
	/// The string kind — a rule name (`"program"`) for a node, a terminal name
	/// (`"Word"`) for a token. The kernel maps this onto the curated WIT
	/// `node-kind` variant set, falling back to `other(name)`.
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
