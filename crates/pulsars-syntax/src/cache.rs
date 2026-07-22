use std::{
	hash::{Hash, Hasher},
	ops::Range,
	sync::Arc,
};

use fxhash::{FxBuildHasher, FxHasher};
use hashbrown::{hash_map::RawEntryMut, HashMap};

use crate::{Language, Node, Syntax, Token};

#[derive(Debug)]
#[repr(transparent)]
struct NoHash<T>(T);

/// The structural hash of a token: its kind folded with its text.
///
/// The single definition of a token's hash — [`Cache::token`] calls it to probe before
/// constructing, and [`Token::new`] calls it to populate the header. Sharing one function
/// is what guarantees the stored hash and the interning key can never disagree.
pub(crate) fn token_hash<L>(kind: L::TokenKind, value: &str) -> u64
where
	L: Language + ?Sized,
{
	let hasher = &mut FxHasher::default();

	kind.hash(hasher);
	value.hash(hasher);

	hasher.finish()
}

/// The structural hash of a syntax node: its kind folded with each child's own hash.
///
/// A Merkle rollup — the children's hashes are read, never recomputed, so hashing a node is
/// O(children) rather than O(subtree). Shared by [`Cache::syntax`] and [`Syntax::new`] for
/// the same reason as [`token_hash`].
pub(crate) fn syntax_hash<L>(kind: L::SyntaxKind, child_hashes: impl Iterator<Item = u64>) -> u64
where
	L: Language + ?Sized,
{
	let hasher = &mut FxHasher::default();

	kind.hash(hasher);

	for hash in child_hashes {
		hash.hash(hasher);
	}

	hasher.finish()
}

#[derive(Debug)]
pub struct Cache<L>
where
	L: Language + ?Sized,
{
	tokens: HashMap<NoHash<Token<L>>, (), FxBuildHasher>,
	syntax: HashMap<NoHash<Syntax<L>>, (), FxBuildHasher>,
}

impl<L> Default for Cache<L>
where
	L: Language + ?Sized,
{
	fn default() -> Self {
		Self::new()
	}
}

impl<L> Cache<L>
where
	L: Language + ?Sized,
{
	pub fn new() -> Self {
		Self {
			tokens: Default::default(),
			syntax: Default::default(),
		}
	}

	pub fn token(&mut self, kind: L::TokenKind, value: &str) -> Token<L> {
		let hash = token_hash::<L>(kind, value);

		let entry = self.tokens.raw_entry_mut().from_hash(hash, |token| {
			token.0 .0.header.kind == kind && token.0.value() == value
		});

		match entry {
			RawEntryMut::Occupied(entry) => entry.key().0.clone(),
			RawEntryMut::Vacant(entry) => {
				// Reuse the hash already computed for the probe: `Token::new` would
				// otherwise re-hash the text, on the hottest path in the lexer.
				let token = Token::with_hash(kind, value, hash);

				// The closure rehashes *existing* keys when the table grows, so it must hash the
				// key it is given — `|_| hash` sends every entry to this one's bucket on the
				// first resize, and every later lookup misses. Reading the memoized header hash
				// makes that correct and free.
				entry.insert_with_hasher(hash, NoHash(token.clone()), (), |token| {
					token.0.structural_hash()
				});

				token
			}
		}
	}

	pub fn syntax(
		&mut self,
		kind: L::SyntaxKind,
		children: &mut Vec<Node<L>>,
		child_range: Range<usize>,
	) -> Syntax<L> {
		let hash = syntax_hash::<L>(
			kind,
			children[child_range.clone()]
				.iter()
				.map(Node::structural_hash),
		);
		let entry = self.syntax.raw_entry_mut().from_hash(hash, |syntax| {
			syntax.0 .0.header.kind == kind
				&& syntax.0.children().len() == child_range.len()
				&& syntax
					.0
					.children()
					.iter()
					.zip(children[child_range.clone()].iter())
					.all(|(l, r)| match (l, r) {
						(Node::Token(left), Node::Token(right)) => Arc::ptr_eq(&left.0, &right.0),
						(Node::Syntax(left), Node::Syntax(right)) => Arc::ptr_eq(&left.0, &right.0),
						_ => false,
					})
		});

		match entry {
			RawEntryMut::Occupied(entry) => {
				let syntax = entry.key().0.clone();
				// Discard the buffered children: the deduped node already holds
				// equivalent (pointer-equal) ones. Draining keeps the caller's
				// flat children buffer consistent.
				children.drain(child_range);
				syntax
			}
			RawEntryMut::Vacant(entry) => {
				let syntax = Syntax::new(kind, children.drain(child_range));

				entry.insert_with_hasher(hash, NoHash(syntax.clone()), (), |syntax| {
					syntax.0.structural_hash()
				});

				syntax
			}
		}
	}
}
