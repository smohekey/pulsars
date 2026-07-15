//! Compact (de)serialization of a green tree ([`Node`]) — the form the kernel caches
//! for a parsed module so plugins can rebuild the tree without re-parsing.
//!
//! The encoding is a preorder walk. Each node is a one-byte tag plus its payload:
//! a **token** carries its terminal id (via [`TokenKind::terminal_id`]) and UTF-8 text;
//! a **syntax** node carries its rule id (via [`SyntaxKind::rule_id`]) and a child count,
//! followed by its children. Decoding maps ids back through
//! [`TokenKind::from_terminal_id`] / [`SyntaxKind::from_rule_id`] and re-interns through a
//! fresh [`Cache`], so the reconstructed tree shares structure exactly like a freshly
//! parsed one. The format is self-describing given the language `L`; it carries no kind
//! *names*, only the language's stable numeric ids.

use crate::{Cache, DeserializeError, Language, Node, SyntaxKind, TokenKind};

const TAG_TOKEN: u8 = 0;
const TAG_SYNTAX: u8 = 1;

/// Serialize a green tree rooted at `node` into a compact byte blob. Pair with
/// [`deserialize_tree`] for the same language `L`.
pub fn serialize_tree<L: Language>(node: &Node<L>) -> Vec<u8> {
	let mut out = Vec::new();
	write_node(&mut out, node);
	out
}

fn write_node<L: Language>(out: &mut Vec<u8>, node: &Node<L>) {
	match node {
		Node::Token(token) => {
			out.push(TAG_TOKEN);
			write_usize(out, token.kind().terminal_id());
			let text = token.value();
			write_usize(out, text.len());
			out.extend_from_slice(text.as_bytes());
		}
		Node::Syntax(syntax) => {
			out.push(TAG_SYNTAX);
			write_usize(out, syntax.kind().rule_id());
			let children = syntax.children();
			write_usize(out, children.len());
			for child in children {
				write_node(out, child);
			}
		}
	}
}

/// Rebuild a green tree from [`serialize_tree`] output, re-interning through a fresh
/// [`Cache`]. The bytes must have been written for the same language `L`.
pub fn deserialize_tree<L: Language>(bytes: &[u8]) -> Result<Node<L>, DeserializeError> {
	let mut reader = Reader { bytes, pos: 0 };
	let mut cache = Cache::new();
	let (_, node) = read_node(&mut reader, &mut cache)?;
	Ok(node)
}

fn read_node<L: Language>(
	reader: &mut Reader,
	cache: &mut Cache<L>,
) -> Result<(u64, Node<L>), DeserializeError> {
	match reader.u8()? {
		TAG_TOKEN => {
			let id = reader.usize()?;
			let text = reader.str()?;
			let kind = <L::TokenKind as TokenKind>::from_terminal_id(id);
			let (hash, token) = cache.token(kind, text);
			Ok((hash, Node::Token(token)))
		}
		TAG_SYNTAX => {
			let id = reader.usize()?;
			let count = reader.usize()?;
			let mut children: Vec<(u64, Node<L>)> = Vec::with_capacity(count);
			for _ in 0..count {
				children.push(read_node(reader, cache)?);
			}
			let kind = <L::SyntaxKind as SyntaxKind>::from_rule_id(id);
			let len = children.len();
			let (hash, syntax) = cache.syntax(kind, &mut children, 0..len);
			Ok((hash, Node::Syntax(syntax)))
		}
		value => Err(DeserializeError::InvalidTag {
			field: "Node",
			value,
		}),
	}
}

fn write_usize(out: &mut Vec<u8>, value: usize) {
	out.extend_from_slice(&(value as u64).to_le_bytes());
}

struct Reader<'a> {
	bytes: &'a [u8],
	pos: usize,
}

impl<'a> Reader<'a> {
	fn u8(&mut self) -> Result<u8, DeserializeError> {
		let byte = *self
			.bytes
			.get(self.pos)
			.ok_or(DeserializeError::UnexpectedEof)?;
		self.pos += 1;
		Ok(byte)
	}

	fn usize(&mut self) -> Result<usize, DeserializeError> {
		let end = self.pos + 8;
		let slice = self
			.bytes
			.get(self.pos..end)
			.ok_or(DeserializeError::UnexpectedEof)?;
		let mut buf = [0u8; 8];
		buf.copy_from_slice(slice);
		self.pos = end;
		Ok(u64::from_le_bytes(buf) as usize)
	}

	fn str(&mut self) -> Result<&'a str, DeserializeError> {
		let len = self.usize()?;
		let end = self.pos + len;
		let slice = self
			.bytes
			.get(self.pos..end)
			.ok_or(DeserializeError::UnexpectedEof)?;
		self.pos = end;
		std::str::from_utf8(slice).map_err(|_| DeserializeError::InvalidUtf8)
	}
}
