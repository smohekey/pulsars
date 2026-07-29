use std::fmt;

use sha2::{Digest, Sha256};

use crate::Diagnostic;

const CONTENT_DOMAIN: &[u8] = b"pulsars-syntax/content/v1";
const DIAGNOSTICS_DOMAIN: &[u8] = b"parse-diagnostics/v1";

/// Allocation-independent content identity for one syntax-runtime value.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct SyntaxContentId([u8; 32]);

impl SyntaxContentId {
	/// Returns the content-address bytes.
	#[must_use]
	pub const fn as_bytes(&self) -> &[u8; 32] {
		&self.0
	}
}

impl fmt::Debug for SyntaxContentId {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		write_hex(&self.0, formatter)
	}
}

impl fmt::Display for SyntaxContentId {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		write_hex(&self.0, formatter)
	}
}

/// Content-addresses an ordered parser-diagnostic sequence.
///
/// Diagnostic offsets and messages both participate. An empty sequence remains
/// distinct from every other syntax-runtime artifact family.
#[must_use]
pub fn diagnostics_content_id(diagnostics: &[Diagnostic]) -> SyntaxContentId {
	let mut encoder = ContentEncoder::new(DIAGNOSTICS_DOMAIN);
	encoder.u64(diagnostics.len() as u64);
	for diagnostic in diagnostics {
		encoder.u64(diagnostic.offset as u64);
		encoder.bytes(diagnostic.message.as_bytes());
	}
	encoder.finish()
}

pub(crate) struct ContentEncoder(Sha256);

impl ContentEncoder {
	pub(crate) fn new(kind: &[u8]) -> Self {
		let mut encoder = Self(Sha256::new());
		encoder.bytes(CONTENT_DOMAIN);
		encoder.bytes(kind);
		encoder
	}

	pub(crate) fn u8(&mut self, value: u8) {
		self.0.update([value]);
	}

	pub(crate) fn u32(&mut self, value: u32) {
		self.0.update(value.to_le_bytes());
	}

	pub(crate) fn u64(&mut self, value: u64) {
		self.0.update(value.to_le_bytes());
	}

	pub(crate) fn bytes(&mut self, value: &[u8]) {
		self.u64(value.len() as u64);
		self.0.update(value);
	}

	pub(crate) fn finish(self) -> SyntaxContentId {
		SyntaxContentId(self.0.finalize().into())
	}
}

fn write_hex(bytes: &[u8; 32], formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
	for byte in bytes {
		write!(formatter, "{byte:02x}")?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn diagnostic_identity_is_ordered_and_position_sensitive() {
		let first = Diagnostic {
			offset: 3,
			message: "expected name".into(),
		};
		let second = Diagnostic {
			offset: 9,
			message: "expected expression".into(),
		};

		assert_eq!(
			diagnostics_content_id(&[first.clone(), second.clone()]),
			diagnostics_content_id(&[first.clone(), second.clone()])
		);
		assert_ne!(
			diagnostics_content_id(&[first.clone(), second.clone()]),
			diagnostics_content_id(&[second, first.clone()])
		);
		assert_ne!(
			diagnostics_content_id(std::slice::from_ref(&first)),
			diagnostics_content_id(&[Diagnostic { offset: 4, ..first }])
		);
	}
}
