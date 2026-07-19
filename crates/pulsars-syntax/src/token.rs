use std::sync::Arc;

use slice_dst::SliceWithHeader;

use crate::{cache::token_hash, Language};

#[derive(Debug)]
pub struct Token<L>(pub(crate) Arc<SliceWithHeader<TokenHeader<L>, u8>>)
where
	L: Language + ?Sized;

impl<L> Token<L>
where
	L: Language + ?Sized,
{
	pub fn new(kind: L::TokenKind, value: &str) -> Self {
		Self::with_hash(kind, value, token_hash::<L>(kind, value))
	}

	/// Build a token whose structural hash is already known, so the caller's probe hash is
	/// not recomputed. `hash` **must** equal [`token_hash`] of the same kind and value.
	pub(crate) fn with_hash(kind: L::TokenKind, value: &str, hash: u64) -> Self {
		debug_assert_eq!(
			hash,
			token_hash::<L>(kind, value),
			"token hash disagrees with its content"
		);

		Self(SliceWithHeader::new(
			TokenHeader { kind, hash },
			value.bytes(),
		))
	}

	pub fn kind(&self) -> L::TokenKind {
		self.0.header.kind
	}

	/// This token's structural hash — its kind folded with its text.
	///
	/// A fast in-process fingerprint (FxHash), **not** proof of equality: a `u64` match narrows
	/// the candidates, and any identity decision must confirm structurally (which is exactly
	/// what [`Cache`](crate::Cache) does). It is also not a durable content address — for that,
	/// hash [`serialize_tree`](crate::serialize_tree) of a canonical tree with a hash of your
	/// own choosing.
	pub fn structural_hash(&self) -> u64 {
		self.0.header.hash
	}

	pub fn value(&self) -> &str {
		unsafe { str::from_utf8_unchecked(&self.0.slice) }
	}

	pub fn len(&self) -> usize {
		self.0.slice.len()
	}

	/// Whether the token's text is empty — true only for a zero-width token (an
	/// assertion), since every lexed token carries at least one byte.
	pub fn is_empty(&self) -> bool {
		self.0.slice.is_empty()
	}
}

impl<L> Clone for Token<L>
where
	L: Language + ?Sized,
{
	fn clone(&self) -> Self {
		Self(self.0.clone())
	}
}

#[derive(Debug)]
pub(crate) struct TokenHeader<L>
where
	L: Language + ?Sized,
{
	pub(crate) kind: L::TokenKind,
	pub(crate) hash: u64,
}
