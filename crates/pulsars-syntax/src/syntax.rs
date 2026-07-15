use std::sync::Arc;

use slice_dst::SliceWithHeader;

use crate::{Language, Node};

#[derive(Debug)]
pub struct Syntax<L>(pub(crate) Arc<SliceWithHeader<SyntaxHeader<L>, Node<L>>>)
where
	L: Language + ?Sized;

impl<L> Syntax<L>
where
	L: Language + ?Sized,
{
	pub fn new(
		kind: L::SyntaxKind,
		children: impl Iterator<Item = Node<L>> + ExactSizeIterator,
	) -> Self {
		// Collect first: computing the width by folding consumes the iterator, so
		// building the slice from it afterwards would yield a childless node.
		let children: Vec<Node<L>> = children.collect();
		let width = children.iter().map(Node::width).sum();

		Self(SliceWithHeader::new(
			SyntaxHeader { kind, width },
			children.into_iter(),
		))
	}

	pub fn kind(&self) -> L::SyntaxKind {
		self.0.header.kind
	}

	pub fn width(&self) -> usize {
		self.0.header.width
	}

	pub fn children(&self) -> &[Node<L>] {
		&self.0.slice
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
}
