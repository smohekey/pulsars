use std::sync::Arc;

use slice_dst::SliceWithHeader;

use crate::{cache::syntax_hash, Language, Node, NonTrivial};

#[derive(Debug)]
pub struct Syntax<L>(pub(crate) Arc<SliceWithHeader<SyntaxHeader<L>, Node<L>>>)
where
	L: Language + ?Sized;

impl<L> Syntax<L>
where
	L: Language + ?Sized,
{
	pub fn new(kind: L::SyntaxKind, children: impl ExactSizeIterator<Item = Node<L>>) -> Self {
		// Collect first: computing the width by folding consumes the iterator, so
		// building the slice from it afterwards would yield a childless node.
		let children: Vec<Node<L>> = children.collect();
		let width = children.iter().map(Node::width).sum();
		// Read the children's stored hashes rather than walking their subtrees, so building a
		// node stays O(children) even on the cache-free paths (`Cursor`'s rebuilds).
		let hash = syntax_hash::<L>(kind, children.iter().map(Node::structural_hash));

		Self(SliceWithHeader::new(
			SyntaxHeader { kind, width, hash },
			children,
		))
	}

	pub fn kind(&self) -> L::SyntaxKind {
		self.0.header.kind
	}

	/// This node's structural hash — its kind folded with each child's hash, memoized at
	/// construction. Two structurally identical subtrees hash equal however they were built.
	///
	/// A fast in-process fingerprint (FxHash), **not** proof of equality: a `u64` match narrows
	/// the candidates, and any identity decision must confirm structurally (which is exactly
	/// what [`Cache`](crate::Cache) does). It is also not a durable content address — for that,
	/// hash [`serialize_tree`](crate::serialize_tree) of a canonical tree with a hash of your
	/// own choosing.
	///
	/// The hash covers trivia, because trivia are real children. Use [`Self::non_trivial`] for
	/// allocation-free comparison or traversal that skips trivia. When a materialized,
	/// serializable canonical tree is required, hash the result of
	/// [`strip_trivia`](crate::strip_trivia).
	pub fn structural_hash(&self) -> u64 {
		self.0.header.hash
	}

	pub fn width(&self) -> usize {
		self.0.header.width
	}

	pub fn children(&self) -> &[Node<L>] {
		&self.0.slice
	}

	/// Returns a read-only projection that skips trivia without building another tree.
	///
	/// The projection retains this syntax node's existing `Arc`, so cloning it is cheap and
	/// [`NonTrivial::syntax`] still exposes the complete lossless subtree.
	#[must_use]
	pub fn non_trivial(&self) -> NonTrivial<L> {
		NonTrivial::new(self.clone())
	}
}

impl<L> Clone for Syntax<L>
where
	L: Language + ?Sized,
{
	fn clone(&self) -> Self {
		Self(self.0.clone())
	}
}

#[derive(Debug)]
pub(crate) struct SyntaxHeader<L>
where
	L: Language + ?Sized,
{
	pub(crate) kind: L::SyntaxKind,
	pub(crate) width: usize,
	pub(crate) hash: u64,
}
