//! Compact, deterministic (de)serialization of a green tree ([`Node`]) — a parsed tree
//! reduced to bytes and back, for caching a parse, comparing two trees, or deriving a
//! durable content address from one.
//!
//! **The determinism is a contract, not an accident.** The bytes are a pure function of the
//! tree's structure — tags, ids, lengths and UTF-8 text in preorder, with fixed-width
//! little-endian integers — carrying no pointers, no hashes, and no dependence on interning
//! history or allocation layout. Two structurally identical trees always serialize to
//! identical bytes, however each was built. That is what lets a caller hash
//! `serialize_tree(&strip_trivia(root))` and get a stable address for a parsed artifact:
//! this module guarantees the encoding is reproducible, [`strip_trivia`](crate::strip_trivia)
//! guarantees the input is canonical, and the choice of hash stays with the caller.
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

/// Why a green tree could not be serialized.
///
/// Both variants mean the same thing: a kind in the tree has no numeric id, so there is
/// nothing to write. That is a property of the *language*, not of the tree — a language whose
/// kinds are hand-written (via `#[derive(TokenKind)]`, say) rather than generated from a
/// compiled grammar has no id map, and cannot participate in serialization at all.
#[derive(Debug, thiserror::Error)]
pub enum SerializeError {
	/// [`TokenKind::terminal_id`] returned `None` for a token in the tree.
	#[error("token kind `{name}` has no terminal id, so it cannot be serialized")]
	UnmappedTokenKind { name: &'static str },
	/// [`SyntaxKind::rule_id`] returned `None` for a node in the tree.
	#[error("syntax kind `{name}` has no rule id, so it cannot be serialized")]
	UnmappedSyntaxKind { name: &'static str },
}

/// Serialize a green tree rooted at `node` into a compact byte blob. Pair with
/// [`deserialize_tree`] for the same language `L`.
///
/// Fails if any kind in the tree has no id ([`SerializeError`]). This is deliberately not a
/// placeholder-and-continue: a tree written with unmapped kinds would decode back as
/// undifferentiated error nodes, and — because every such kind writes the *same* bytes — two
/// structurally unrelated trees would serialize identically. For a content-addressed consumer
/// that means two different artifacts sharing one address, silently.
pub fn serialize_tree<L: Language>(node: &Node<L>) -> Result<Vec<u8>, SerializeError> {
	let mut out = Vec::new();
	write_node(&mut out, node)?;
	Ok(out)
}

fn write_node<L: Language>(out: &mut Vec<u8>, node: &Node<L>) -> Result<(), SerializeError> {
	match node {
		Node::Token(token) => {
			let kind = token.kind();
			let id = kind
				.terminal_id()
				.ok_or(SerializeError::UnmappedTokenKind { name: kind.name() })?;

			out.push(TAG_TOKEN);
			write_usize(out, id);
			let text = token.value();
			write_usize(out, text.len());
			out.extend_from_slice(text.as_bytes());
		}
		Node::Syntax(syntax) => {
			let kind = syntax.kind();
			let id = kind
				.rule_id()
				.ok_or(SerializeError::UnmappedSyntaxKind { name: kind.name() })?;

			out.push(TAG_SYNTAX);
			write_usize(out, id);
			let children = syntax.children();
			write_usize(out, children.len());
			for child in children {
				write_node(out, child)?;
			}
		}
	}

	Ok(())
}

/// Rebuild a green tree from [`serialize_tree`] output, re-interning through a fresh
/// [`Cache`]. The bytes must have been written for the same language `L`.
pub fn deserialize_tree<L: Language>(bytes: &[u8]) -> Result<Node<L>, DeserializeError> {
	let mut reader = Reader { bytes, pos: 0 };
	let mut cache = Cache::new();
	read_node(&mut reader, &mut cache)
}

fn read_node<L: Language>(
	reader: &mut Reader,
	cache: &mut Cache<L>,
) -> Result<Node<L>, DeserializeError> {
	match reader.u8()? {
		TAG_TOKEN => {
			let id = reader.usize()?;
			let text = reader.str()?;
			let kind = <L::TokenKind as TokenKind>::from_terminal_id(id).ok_or(
				DeserializeError::UnknownId {
					field: "terminal id",
					value: id,
				},
			)?;
			Ok(Node::Token(cache.token(kind, text)))
		}
		TAG_SYNTAX => {
			let id = reader.usize()?;
			let count = reader.usize()?;
			let mut children: Vec<Node<L>> = Vec::with_capacity(count);
			for _ in 0..count {
				children.push(read_node(reader, cache)?);
			}
			let kind = <L::SyntaxKind as SyntaxKind>::from_rule_id(id).ok_or(
				DeserializeError::UnknownId {
					field: "rule id",
					value: id,
				},
			)?;
			let len = children.len();
			Ok(Node::Syntax(cache.syntax(kind, &mut children, 0..len)))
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
