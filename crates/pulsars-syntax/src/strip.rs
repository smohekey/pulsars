//! Trivia stripping — projecting a lossless tree onto its canonical, cosmetic-invariant form.
//!
//! Trivia (whitespace, comments) are real green children: the lexer buffers them and
//! [`LexDriver::place_pending`](crate::builder) attaches them as ordinary [`Node::Token`]
//! siblings, leading the significant token they precede. That is what makes the tree lossless,
//! and it is also what makes any hash over the tree sensitive to reformatting. Stripping removes
//! them, so two trees that differ only in whitespace and comments become the *same* tree.

use crate::{Cache, Language, Node, TokenKind};

/// Strip every trivia token from `root`, returning a canonical trivia-free tree.
///
/// Trivia is classified by [`TokenKind::is_trivia`], which the builder generates from the
/// grammar's trivia terminals — so this needs no [`ParseTable`](crate::ParseTable). A language
/// whose grammar is chosen or loaded at runtime, and so cannot classify trivia from a method
/// fixed per type, should call [`strip_trivia_with`] instead and thread its own predicate.
///
/// The transform is non-destructive: `root` is untouched and the result shares no allocation
/// with it (widths and children change all the way up the spine).
///
/// # This tree is for identity, not for editing
///
/// Offsets over the stripped tree no longer map to source positions. It is an
/// **identity/comparison artifact only** — diagnostics, editing and span reporting stay on the
/// original lossless CST. It is a projection *for hashing and equality*, never a replacement for
/// the parsed tree.
///
/// # Content addressing
///
/// A durable content address is `hash(serialize_tree(&strip_trivia(root)))`, with the hash of
/// your choosing. This crate guarantees the two halves that make that work — the tree is
/// canonical and [`serialize_tree`](crate::serialize_tree) is deterministic — and deliberately
/// takes no position on the hash or the store.
pub fn strip_trivia<L>(root: &Node<L>) -> Node<L>
where
	L: Language,
{
	strip_trivia_with(root, &mut Cache::new(), |kind| kind.is_trivia())
}

/// [`strip_trivia`] with both knobs exposed: an explicit trivia predicate, and a caller-owned
/// [`Cache`] to intern the result into.
///
/// Sharing one `Cache` across several strips is the point of the parameter — identical stripped
/// subtrees then come back [`ptr_eq`](Node::ptr_eq), so a consumer memoizing on subtree identity
/// gets that for free rather than by deep comparison.
pub fn strip_trivia_with<L>(
	root: &Node<L>,
	cache: &mut Cache<L>,
	is_trivia: impl Fn(L::TokenKind) -> bool,
) -> Node<L>
where
	L: Language,
{
	// A root that is itself trivia (an all-trivia input) has nowhere to be dropped to — there is
	// no empty `Node` — so it survives. Only children are ever filtered.
	strip(root, cache, &is_trivia).unwrap_or_else(|| root.clone())
}

/// Rebuild `node` without its trivia, or `None` if the node *is* trivia and should be dropped.
fn strip<L>(
	node: &Node<L>,
	cache: &mut Cache<L>,
	is_trivia: &impl Fn(L::TokenKind) -> bool,
) -> Option<Node<L>>
where
	L: Language,
{
	match node {
		Node::Token(token) => {
			if is_trivia(token.kind()) {
				return None;
			}

			// Re-intern rather than clone the `Arc`, so every node in the stripped tree —
			// leaves included — is deduped against this cache.
			Some(cache.token(token.kind(), token.value()).into())
		}
		Node::Syntax(syntax) => {
			let mut kept = Vec::with_capacity(syntax.children().len());

			for child in syntax.children() {
				if let Some(child) = strip(child, cache, is_trivia) {
					kept.push(child);
				}
			}

			// A node whose children were all trivia becomes empty rather than disappearing:
			// stripping removes trivia, it does not reshape the tree.
			let len = kept.len();

			Some(cache.syntax(syntax.kind(), &mut kept, 0..len).into())
		}
	}
}
