use std::sync::Arc;

use crate::{Language, Syntax, Token};

/// A node in the green tree: the untyped sum every syntax tree is built from — either a
/// leaf [`Token`] (carrying its source text) or an interior [`Syntax`] node (carrying
/// child nodes). The tree is lossless: concatenating every token's text, trivia included,
/// reproduces the source byte for byte. Nodes are structurally shared (`Arc`), so cloning
/// is cheap and an edit that rewrites one subtree leaves the others' identities intact.
#[derive(Debug)]
pub enum Node<L>
where
	L: Language + ?Sized,
{
	Token(Token<L>),
	Syntax(Syntax<L>),
}

impl<L> Node<L>
where
	L: Language + ?Sized,
{
	pub fn width(&self) -> usize {
		match self {
			Node::Token(token) => token.len(),
			Node::Syntax(syntax) => syntax.width(),
		}
	}

	/// This node's memoized structural hash — see [`Syntax::structural_hash`] and
	/// [`Token::structural_hash`]. A fingerprint for narrowing, never proof of equality.
	pub fn structural_hash(&self) -> u64 {
		match self {
			Node::Token(token) => token.structural_hash(),
			Node::Syntax(syntax) => syntax.structural_hash(),
		}
	}

	/// Whether these two nodes share the same green allocation — i.e. they are the
	/// *same* interned subtree, not merely structurally equal. After an edit, an
	/// untouched off-spine subtree is `ptr_eq` to its pre-edit self: rebuilding only
	/// the spine reuses every sibling `Arc`. This is the observable face of
	/// re-intern-on-edit and the basis for incremental subtree reuse.
	pub fn ptr_eq(&self, other: &Self) -> bool
	where
		L: Language,
	{
		match (self, other) {
			(Node::Token(left), Node::Token(right)) => Arc::ptr_eq(&left.0, &right.0),
			(Node::Syntax(left), Node::Syntax(right)) => Arc::ptr_eq(&left.0, &right.0),
			_ => false,
		}
	}
}

impl<L> Clone for Node<L>
where
	L: Language,
{
	fn clone(&self) -> Self {
		match self {
			Self::Token(token) => Self::Token(token.clone()),
			Self::Syntax(syntax) => Self::Syntax(syntax.clone()),
		}
	}
}

impl<L> From<Token<L>> for Node<L>
where
	L: Language + ?Sized,
{
	fn from(value: Token<L>) -> Self {
		Self::Token(value)
	}
}

impl<L> From<Syntax<L>> for Node<L>
where
	L: Language + ?Sized,
{
	fn from(value: Syntax<L>) -> Self {
		Self::Syntax(value)
	}
}
