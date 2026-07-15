use std::str::Utf8Error;

/// A borrowed view over UTF-8 source text, handed to a [`TokenReader`](crate::TokenReader).
#[derive(Debug)]
pub struct Source<'source>(&'source str);

impl<'source> From<&'source str> for Source<'source> {
	fn from(value: &'source str) -> Self {
		Self(value)
	}
}

impl<'source> Source<'source> {
	pub fn new(value: &'source str) -> Self {
		Self(value)
	}

	pub fn try_from_bytes(bytes: &'source [u8]) -> Result<Self, Utf8Error> {
		std::str::from_utf8(bytes).map(Self)
	}

	pub fn value(&self) -> &'source [u8] {
		self.0.as_bytes()
	}
}
