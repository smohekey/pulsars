use std::sync::Arc;

use slice_dst::SliceWithHeader;

use crate::{
	cache::syntax_hash, content::ContentEncoder, Language, Node, NonTrivial, SyntaxContentId,
	SyntaxKind, TokenKind,
};

const FULL_CONTENT_DOMAIN: &[u8] = b"lossless-tree/v1";
const NON_TRIVIAL_CONTENT_DOMAIN: &[u8] = b"non-trivial-tree/v1";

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
	/// what [`Cache`](crate::Cache) does). Use [`Self::content_id`] when a durable lossless
	/// identity is required.
	///
	/// The hash covers trivia, because trivia are real children. Use [`Self::non_trivial`] for
	/// allocation-free comparison or traversal that skips trivia, or
	/// [`Self::non_trivial_content_id`] for its durable content identity.
	pub fn structural_hash(&self) -> u64 {
		self.0.header.hash
	}

	/// Returns a durable content identity for the complete lossless subtree.
	///
	/// Syntax kinds, token kinds, token text, and trivia all participate. This
	/// is independent of green allocation identity and the process-local
	/// [`Self::structural_hash`].
	#[must_use]
	pub fn content_id(&self) -> SyntaxContentId {
		let mut encoder = ContentEncoder::new(FULL_CONTENT_DOMAIN);
		encode_syntax(self, &mut encoder);
		encoder.finish()
	}

	/// Returns a durable content identity for the subtree's non-trivia projection.
	///
	/// Trivia remains retained by this syntax allocation but does not
	/// participate in the returned identity.
	#[must_use]
	pub fn non_trivial_content_id(&self) -> SyntaxContentId {
		let mut encoder = ContentEncoder::new(NON_TRIVIAL_CONTENT_DOMAIN);
		self.non_trivial().walk(|event| match event {
			crate::NonTrivialEvent::Syntax { kind, children } => {
				encoder.u8(1);
				encoder.bytes(kind.name().as_bytes());
				encoder.u64(children as u64);
			}
			crate::NonTrivialEvent::Token { kind, text } => {
				encoder.u8(0);
				encoder.bytes(kind.name().as_bytes());
				encoder.bytes(text.as_bytes());
			}
		});
		encoder.finish()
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

fn encode_syntax<L>(syntax: &Syntax<L>, encoder: &mut ContentEncoder)
where
	L: Language + ?Sized,
{
	encoder.u8(1);
	encoder.bytes(syntax.kind().name().as_bytes());
	encoder.u64(syntax.children().len() as u64);
	for child in syntax.children() {
		match child {
			Node::Syntax(syntax) => encode_syntax(syntax, encoder),
			Node::Token(token) => {
				encoder.u8(0);
				encoder.bytes(token.kind().name().as_bytes());
				encoder.bytes(token.value().as_bytes());
			}
		}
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

#[cfg(test)]
mod tests {
	use regex_automata::dfa::dense;

	use super::*;
	use crate::{Token, TokenMode};

	struct TestLanguage;

	#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
	enum TestToken {
		Word,
		Trivia,
		Error,
		Eof,
	}

	struct TestMode;

	impl TokenMode for TestMode {
		type Language = TestLanguage;

		fn dfa() -> &'static dense::DFA<&'static [u32]> {
			panic!("fingerprint tests do not lex")
		}

		fn to_kind(_: u32) -> TestToken {
			panic!("fingerprint tests do not lex")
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
				Self::Word => "Word",
				Self::Trivia => "Trivia",
				Self::Error => "Error",
				Self::Eof => "Eof",
			}
		}

		fn is_trivia(&self) -> bool {
			matches!(self, Self::Trivia)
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

	fn root(word: &str, trivia: &str) -> Syntax<TestLanguage> {
		Syntax::new(
			TestSyntax::Root,
			[
				Token::new(TestToken::Word, word).into(),
				Token::new(TestToken::Trivia, trivia).into(),
			]
			.into_iter(),
		)
	}

	#[test]
	fn durable_content_distinguishes_lossless_and_non_trivial_views() {
		let compact = root("value", " ");
		let formatted = root("value", "\n\t");
		let changed = root("other", " ");

		assert_ne!(compact.content_id(), formatted.content_id());
		assert_eq!(
			compact.non_trivial_content_id(),
			formatted.non_trivial_content_id()
		);
		assert_ne!(
			compact.non_trivial_content_id(),
			changed.non_trivial_content_id()
		);
		assert_eq!(compact.content_id(), compact.clone().content_id());
	}
}
