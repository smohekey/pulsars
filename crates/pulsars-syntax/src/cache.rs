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

#[derive(Debug)]
pub struct Cache<L>
where
	L: Language + ?Sized,
{
	tokens: HashMap<NoHash<Token<L>>, (), FxBuildHasher>,
	syntax: HashMap<NoHash<Syntax<L>>, (), FxBuildHasher>,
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

	fn token_hash(kind: L::TokenKind, value: &str) -> u64 {
		let hasher = &mut FxHasher::default();

		kind.hash(hasher);
		value.hash(hasher);

		hasher.finish()
	}

	pub fn token(&mut self, kind: L::TokenKind, value: &str) -> (u64, Token<L>) {
		let hash = Self::token_hash(kind, value);

		let entry = self.tokens.raw_entry_mut().from_hash(hash, |token| {
			token.0 .0.header.kind == kind && token.0.value() == value
		});

		let token = match entry {
			RawEntryMut::Occupied(entry) => entry.key().0.clone(),
			RawEntryMut::Vacant(entry) => {
				let token = Token::new(kind, value);

				entry.insert_with_hasher(hash, NoHash(token.clone()), (), |_| hash);

				token
			}
		};

		(hash, token)
	}

	fn syntax_hash(
		kind: L::SyntaxKind,
		children: &mut Vec<(u64, Node<L>)>,
		child_range: Range<usize>,
	) -> u64 {
		let hasher = &mut FxHasher::default();

		kind.hash(hasher);

		for &(hash, _) in children[child_range].iter() {
			hash.hash(hasher);
		}

		hasher.finish()
	}

	pub fn syntax(
		&mut self,
		kind: L::SyntaxKind,
		children: &mut Vec<(u64, Node<L>)>,
		child_range: Range<usize>,
	) -> (u64, Syntax<L>) {
		let hash = Self::syntax_hash(kind, children, child_range.clone());
		let entry = self.syntax.raw_entry_mut().from_hash(hash, |syntax| {
			syntax.0 .0.header.kind == kind
				&& syntax.0.children().len() == child_range.len()
				&& syntax
					.0
					.children()
					.iter()
					.zip(children[child_range.clone()].iter().map(|(_, v)| v))
					.all(|(l, r)| match (l, r) {
						(Node::Token(left), Node::Token(right)) => Arc::ptr_eq(&left.0, &right.0),
						(Node::Syntax(left), Node::Syntax(right)) => Arc::ptr_eq(&left.0, &right.0),
						_ => false,
					})
		});

		let syntax = match entry {
			RawEntryMut::Occupied(entry) => {
				let syntax = entry.key().0.clone();
				// Discard the buffered children: the deduped node already holds
				// equivalent (pointer-equal) ones. Draining keeps the caller's
				// flat children buffer consistent.
				children.drain(child_range);
				syntax
			}
			RawEntryMut::Vacant(entry) => {
				let syntax = Syntax::new(kind, children.drain(child_range).map(|(_, node)| node));

				entry.insert_with_hasher(hash, NoHash(syntax.clone()), (), |_| hash);

				syntax
			}
		};

		(hash, syntax)
	}
}
