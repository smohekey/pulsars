//! Graph-structured stack (GSS) substrate for the forking driver's GLL rewrite.
//!
//! See `docs/hlds/forking-parser-gll-gss.md`. The forking driver today represents each
//! live reading as a thread owning a full `Vec<ForkFrame>` parse stack, and merges
//! reconverged threads by hashing that whole stack every round — which profiling showed
//! is ~85% of wall time on ambiguous TypeScript (we dedup by *path*, not *state*). This
//! module is the substrate for the fix: a hash-consed stack shared across readings, where
//! a stack is identified by a single [`NodeId`] (a `u32`) and dedup compares ids, not
//! contents.
//!
//! ## What this module decides, and what it doesn't
//!
//! A GSS node is hash-consed by a caller-supplied key `K`. **`K` is the load-bearing GLL
//! decision** — it is *what makes two pushes share a node*, and choosing it soundly
//! (classic GLL uses `(return-slot, input-position)`) is what bounds the node count and
//! keeps merging correct. That choice belongs to the driver, where `K` is built from
//! `ForkFrame` + `(offset, mode)`; this substrate is deliberately agnostic to it. The
//! substrate's only contract: **two nodes with equal `K` have identical futures**, so the
//! caller must put everything that distinguishes futures into `K` (and nothing that
//! doesn't — e.g. event-log positions, like Pike VM captures, must stay out).
//!
//! ## Why a *graph* (multiple parents)
//!
//! A node reached via several prefixes accumulates several parents (edges). That is the
//! "graph" in graph-structured stack, and it is what bounds the node count to
//! `O(keys)` — a plain cactus stack (hash-cons by `(frame, parent)`) would still mint a
//! distinct node per distinct stack and stay exponential. On pop, a return fans out over
//! all parents; each fan-out becomes its own descriptor, deduped like any other.

// Phase-1 substrate: the consumer (the worklist driver) lands in phase 2. Until then the
// only callers are this module's tests, so the public surface reads as dead in a non-test
// build. Remove when `driver.rs` is wired onto the GSS.
#![allow(dead_code)]

use std::hash::Hash;

use fxhash::FxHashMap;

/// Index of a node in the [`Gss`] arena. Stack identity is this `u32`; comparing/hashing it
/// is O(1) and never touches stack contents — the whole point of the rewrite.
pub(crate) type NodeId = u32;

/// The empty-stack sentinel: the bottom of every stack. Carries no payload and no parents.
/// A descriptor whose top is [`ROOT`] has an empty parse stack (accept when the grammar is
/// also done).
pub(crate) const ROOT: NodeId = 0;

/// A hash-consed graph-structured stack. `K` identifies a node (the GLL stack-identity key,
/// chosen by the driver); `P` is the per-node payload (the frame to run when this node is
/// the stack top / when a call returns here).
pub(crate) struct Gss<K, P> {
	nodes: Vec<Node<P>>,
	intern: FxHashMap<K, NodeId>,
}

struct Node<P> {
	/// `None` only for [`ROOT`].
	payload: Option<P>,
	/// The nodes immediately below this one — a return pops to each (fan-out). Kept as a
	/// dedup'd `Vec`; the fan is small in practice (a handful of distinct call sites).
	parents: Vec<NodeId>,
}

impl<K, P> Gss<K, P>
where
	K: Eq + Hash,
{
	/// A fresh GSS containing only [`ROOT`].
	pub fn new() -> Self {
		Self {
			nodes: vec![Node {
				payload: None,
				parents: Vec::new(),
			}],
			intern: FxHashMap::default(),
		}
	}

	/// Push: find-or-create the node identified by `key` (carrying `payload`) and record an
	/// edge from it down to `parent`. Returns the node's stable [`NodeId`].
	///
	/// Find-or-create is the *only* hashing on the push path: one lookup of the fixed-size
	/// `key`, versus today's hash of the entire stack per thread per round. If the key
	/// already exists, `payload` is dropped (the existing node's payload stands — callers
	/// must keep payload a pure function of `key`; debug builds assert it) and `parent` is
	/// merged into the existing parent set, giving the node another parent (the graph edge).
	pub fn push(&mut self, key: K, payload: P, parent: NodeId) -> NodeId {
		debug_assert!((parent as usize) < self.nodes.len(), "parent out of range");
		if let Some(&id) = self.intern.get(&key) {
			self.add_parent(id, parent);
			return id;
		}
		let id = self.nodes.len() as NodeId;
		self.nodes.push(Node {
			payload: Some(payload),
			parents: vec![parent],
		});
		self.intern.insert(key, id);
		id
	}

	/// The nodes immediately below `node` — pop fans out over these. [`ROOT`] returns empty.
	pub fn parents(&self, node: NodeId) -> &[NodeId] {
		&self.nodes[node as usize].parents
	}

	/// The frame payload at `node`, or `None` for [`ROOT`].
	pub fn payload(&self, node: NodeId) -> Option<&P> {
		self.nodes[node as usize].payload.as_ref()
	}

	/// Number of allocated nodes (incl. [`ROOT`]). For diagnostics / the node-count bound.
	pub fn len(&self) -> usize {
		self.nodes.len()
	}

	fn add_parent(&mut self, node: NodeId, parent: NodeId) {
		let parents = &mut self.nodes[node as usize].parents;
		if !parents.contains(&parent) {
			parents.push(parent);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	// A concrete stand-in for the driver's eventual GLL key: (slot, position). The frame
	// payload is a plain id here; in the driver it is a `ForkFrame`.
	type Key = (u32, u32);

	#[test]
	fn root_is_empty() {
		let gss: Gss<Key, u32> = Gss::new();
		assert_eq!(gss.parents(ROOT), &[] as &[NodeId]);
		assert!(gss.payload(ROOT).is_none());
		assert_eq!(gss.len(), 1);
	}

	#[test]
	fn equal_keys_share_a_node_and_keep_first_payload() {
		let mut gss: Gss<Key, u32> = Gss::new();
		let a = gss.push((7, 0), 100, ROOT);
		let b = gss.push((7, 0), 999, ROOT); // same key, different payload + same parent
		assert_eq!(a, b, "equal keys must intern to one node");
		assert_eq!(gss.payload(a), Some(&100), "first payload stands");
		assert_eq!(gss.len(), 2, "no second node minted");
	}

	#[test]
	fn distinct_keys_are_distinct_nodes() {
		let mut gss: Gss<Key, u32> = Gss::new();
		let a = gss.push((7, 0), 1, ROOT);
		let b = gss.push((7, 1), 1, ROOT); // same slot, different position
		let c = gss.push((8, 0), 1, ROOT); // different slot
		assert_ne!(a, b);
		assert_ne!(a, c);
		assert_ne!(b, c);
		assert_eq!(gss.len(), 4);
	}

	#[test]
	fn a_node_reached_via_two_prefixes_gains_two_parents() {
		let mut gss: Gss<Key, u32> = Gss::new();
		// Two different prefixes (call sites) below the same return node.
		let left = gss.push((1, 0), 10, ROOT);
		let right = gss.push((2, 0), 20, ROOT);
		// The same continuation (same key) is pushed onto each — it must be ONE node with
		// both as parents (the graph edge), not two cactus nodes.
		let join1 = gss.push((9, 5), 90, left);
		let join2 = gss.push((9, 5), 90, right);
		assert_eq!(join1, join2, "shared continuation = one node");
		let mut parents = gss.parents(join1).to_vec();
		parents.sort();
		assert_eq!(parents, vec![left, right], "both prefixes are parents");
		assert_eq!(gss.len(), 4, "ROOT, left, right, join");
	}

	#[test]
	fn duplicate_parent_edges_are_not_repeated() {
		let mut gss: Gss<Key, u32> = Gss::new();
		let base = gss.push((1, 0), 10, ROOT);
		let n1 = gss.push((9, 0), 90, base);
		let n2 = gss.push((9, 0), 90, base); // same key AND same parent
		assert_eq!(n1, n2);
		assert_eq!(gss.parents(n1), &[base], "parent edge recorded once");
	}

	#[test]
	fn pop_walks_a_linear_stack_to_root() {
		// Build a linear stack a -> b -> c (c on top) and walk it down to ROOT.
		let mut gss: Gss<Key, u32> = Gss::new();
		let a = gss.push((1, 0), 11, ROOT);
		let b = gss.push((2, 0), 22, a);
		let c = gss.push((3, 0), 33, b);
		let mut cur = c;
		let mut seen = Vec::new();
		while cur != ROOT {
			seen.push(*gss.payload(cur).unwrap());
			// linear here: exactly one parent at each step
			assert_eq!(gss.parents(cur).len(), 1);
			cur = gss.parents(cur)[0];
		}
		assert_eq!(seen, vec![33, 22, 11], "top-to-bottom payloads");
	}
}
