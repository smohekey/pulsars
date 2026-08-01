use std::{ops::Range, sync::Arc};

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

#[derive(Clone, Debug, Default)]
pub(crate) struct RoleBoundaries(Arc<[RoleBoundary]>);

impl RoleBoundaries {
	pub(crate) fn new(entries: impl Into<Arc<[RoleBoundary]>>) -> Self {
		Self(entries.into())
	}

	pub(crate) fn resolve<L: Language>(
		&self,
		root: &Node<L>,
		role: SyntaxRoleId,
		occurrence: usize,
	) -> Option<Range<usize>> {
		let boundary = self
			.0
			.iter()
			.filter(|entry| entry.role == role)
			.nth(occurrence)?;
		let offsets = significant_boundaries(root);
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
