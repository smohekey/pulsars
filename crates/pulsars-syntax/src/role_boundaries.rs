use std::{
	collections::HashMap,
	ops::Range,
	sync::{Arc, OnceLock},
};

use crate::{Language, Node, SyntaxRoleId, TokenKind};

/// One parser-recorded grammar-role span in significant-token coordinates.
///
/// This sidecar is intentionally separate from green nodes and their content
/// identity. A boundary position `n` means immediately after the first `n`
/// non-trivia tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RoleBoundary {
	pub(crate) role: SyntaxRoleId,
	pub(crate) start: u32,
	pub(crate) end: u32,
}

#[derive(Debug, Default)]
pub(crate) struct RoleBoundaries {
	entries: Arc<[RoleBoundary]>,
	occurrences: Arc<HashMap<SyntaxRoleId, Vec<usize>>>,
	offsets: OnceLock<Vec<usize>>,
}

impl Clone for RoleBoundaries {
	fn clone(&self) -> Self {
		Self {
			entries: self.entries.clone(),
			occurrences: self.occurrences.clone(),
			// A clone may be retained across a token-text edit. Significant-token
			// coordinates remain valid, but their byte offsets must be rebuilt for
			// the edited root.
			offsets: OnceLock::new(),
		}
	}
}

impl RoleBoundaries {
	pub(crate) fn new(entries: impl Into<Arc<[RoleBoundary]>>) -> Self {
		let entries = entries.into();
		let mut occurrences = HashMap::<SyntaxRoleId, Vec<usize>>::new();
		for (index, boundary) in entries.iter().enumerate() {
			occurrences.entry(boundary.role).or_default().push(index);
		}
		Self {
			entries,
			occurrences: Arc::new(occurrences),
			offsets: OnceLock::new(),
		}
	}

	pub(crate) fn resolve<L: Language>(
		&self,
		root: &Node<L>,
		role: SyntaxRoleId,
		occurrence: usize,
	) -> Option<Range<usize>> {
		let index = *self.occurrences.get(&role)?.get(occurrence)?;
		let boundary = self.entries.get(index)?;
		let offsets = self.offsets.get_or_init(|| significant_boundaries(root));
		let start = *offsets.get(boundary.start as usize)?;
		let end = *offsets.get(boundary.end as usize)?;
		Some(start..end)
	}
}

fn significant_boundaries<L: Language>(root: &Node<L>) -> Vec<usize> {
	fn walk<L: Language>(node: &Node<L>, offset: &mut usize, boundaries: &mut Vec<usize>) {
		match node {
			Node::Token(token) => {
				*offset += token.len();
				if !token.kind().is_trivia() {
					boundaries.push(*offset);
				}
			}
			Node::Syntax(syntax) => {
				for child in syntax.children() {
					walk(child, offset, boundaries);
				}
			}
		}
	}

	let mut boundaries = vec![0];
	let mut offset = 0;
	walk(root, &mut offset, &mut boundaries);
	boundaries
}

#[cfg(test)]
mod tests {
	use regex_automata::dfa::dense;

	use super::*;
	use crate::{Syntax, SyntaxKind, Token, TokenMode};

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
			panic!("role-boundary tests do not lex")
		}

		fn to_kind(_: u32) -> TestToken {
			panic!("role-boundary tests do not lex")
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
				Self::Word => "word",
				Self::Trivia => "trivia",
				Self::Error => "error",
				Self::Eof => "eof",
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

	fn root(first: &str) -> Node<TestLanguage> {
		Syntax::new(
			TestSyntax::Root,
			[
				Token::new(TestToken::Word, first).into(),
				Token::new(TestToken::Trivia, " ").into(),
				Token::new(TestToken::Word, "bc").into(),
			]
			.into_iter(),
		)
		.into()
	}

	#[test]
	fn occurrence_lookup_indexes_once_and_clones_invalidate_byte_offsets() {
		let first = SyntaxRoleId::new(3);
		let second = SyntaxRoleId::new(7);
		let boundaries = RoleBoundaries::new(vec![
			RoleBoundary {
				role: first,
				start: 0,
				end: 1,
			},
			RoleBoundary {
				role: second,
				start: 2,
				end: 2,
			},
			RoleBoundary {
				role: first,
				start: 1,
				end: 2,
			},
		]);
		let original = root("a");

		assert_eq!(boundaries.resolve(&original, first, 0), Some(0..1));
		assert_eq!(boundaries.resolve(&original, first, 1), Some(1..4));
		assert_eq!(boundaries.resolve(&original, second, 0), Some(4..4));
		let cached = boundaries.offsets.get().unwrap().as_ptr();
		assert_eq!(boundaries.resolve(&original, first, 0), Some(0..1));
		assert_eq!(boundaries.offsets.get().unwrap().as_ptr(), cached);

		let cloned = boundaries.clone();
		assert!(cloned.offsets.get().is_none());
		assert_eq!(cloned.resolve(&root("aaaa"), first, 1), Some(4..7));
	}
}
