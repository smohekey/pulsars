use std::sync::Arc;

use slice_dst::SliceWithHeader;

use crate::Language;

#[derive(Debug)]
pub struct Token<L>(pub(crate) Arc<SliceWithHeader<TokenHeader<L>, u8>>)
where
	L: Language + ?Sized;

impl<L> Token<L>
where
	L: Language + ?Sized,
{
	pub fn new(kind: L::TokenKind, value: &str) -> Self {
		Self(SliceWithHeader::new(TokenHeader { kind }, value.bytes()))
	}

	pub fn kind(&self) -> L::TokenKind {
		self.0.header.kind
	}

	pub fn value(&self) -> &str {
		unsafe { str::from_utf8_unchecked(&self.0.slice) }
	}

	pub fn len(&self) -> usize {
		self.0.slice.len()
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
}
