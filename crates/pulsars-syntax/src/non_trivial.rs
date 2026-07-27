use crate::{Language, Node, Syntax, TokenKind};

/// An allocation-free projection of a lossless syntax subtree that skips trivia tokens.
///
/// The projection retains the original [`Syntax`] allocation. It does not build a second tree,
/// so the complete source-preserving subtree remains available through [`syntax`](Self::syntax).
#[derive(Debug)]
pub struct NonTrivial<L>
where
	L: Language + ?Sized,
{
	syntax: Syntax<L>,
}

impl<L> NonTrivial<L>
where
	L: Language + ?Sized,
{
	pub(crate) fn new(syntax: Syntax<L>) -> Self {
		Self { syntax }
	}

	/// Returns the complete lossless subtree behind this projection.
	#[must_use]
	pub fn syntax(&self) -> &Syntax<L> {
		&self.syntax
	}

	/// Visits the projected subtree in pre-order.
	///
	/// Syntax nodes remain in the traversal even when all their children are trivia. Each
	/// syntax event reports its number of direct non-trivia children.
	pub fn walk<'a>(&'a self, mut visit: impl FnMut(NonTrivialEvent<'a, L>)) {
		walk_syntax(&self.syntax, &mut visit);
	}
}

impl<L> Clone for NonTrivial<L>
where
	L: Language + ?Sized,
{
	fn clone(&self) -> Self {
		Self::new(self.syntax.clone())
	}
}

impl<L> PartialEq for NonTrivial<L>
where
	L: Language,
{
	fn eq(&self, other: &Self) -> bool {
		syntax_eq(&self.syntax, &other.syntax)
	}
}

/// One item in a pre-order [`NonTrivial::walk`].
#[derive(Debug)]
pub enum NonTrivialEvent<'a, L>
where
	L: Language + ?Sized,
{
	/// A syntax node and its number of direct non-trivia children.
	Syntax {
		kind: L::SyntaxKind,
		children: usize,
	},
	/// A non-trivia token.
	Token { kind: L::TokenKind, text: &'a str },
}

fn walk_syntax<'a, L>(syntax: &'a Syntax<L>, visit: &mut impl FnMut(NonTrivialEvent<'a, L>))
where
	L: Language + ?Sized,
{
	visit(NonTrivialEvent::Syntax {
		kind: syntax.kind(),
		children: syntax
			.children()
			.iter()
			.filter(|node| !is_trivia(node))
			.count(),
	});

	for child in syntax.children().iter().filter(|node| !is_trivia(node)) {
		match child {
			Node::Syntax(syntax) => walk_syntax(syntax, visit),
			Node::Token(token) => visit(NonTrivialEvent::Token {
				kind: token.kind(),
				text: token.value(),
			}),
		}
	}
}

fn syntax_eq<L>(left: &Syntax<L>, right: &Syntax<L>) -> bool
where
	L: Language,
{
	if left.kind() != right.kind() {
		return false;
	}

	let mut left = left.children().iter().filter(|node| !is_trivia(node));
	let mut right = right.children().iter().filter(|node| !is_trivia(node));

	loop {
		match (left.next(), right.next()) {
			(None, None) => return true,
			(Some(left), Some(right)) if node_eq(left, right) => {}
			_ => return false,
		}
	}
}

fn node_eq<L>(left: &Node<L>, right: &Node<L>) -> bool
where
	L: Language,
{
	match (left, right) {
		(Node::Token(left), Node::Token(right)) => {
			left.kind() == right.kind() && left.value() == right.value()
		}
		(Node::Syntax(left), Node::Syntax(right)) => syntax_eq(left, right),
		(Node::Token(_), Node::Syntax(_)) | (Node::Syntax(_), Node::Token(_)) => false,
	}
}

fn is_trivia<L>(node: &Node<L>) -> bool
where
	L: Language + ?Sized,
{
	matches!(node, Node::Token(token) if token.kind().is_trivia())
}
