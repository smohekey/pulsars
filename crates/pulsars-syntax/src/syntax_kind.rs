use std::{fmt::Debug, hash::Hash};

use crate::Language;

pub trait SyntaxKind: Copy + Clone + Debug + PartialEq + Hash {
	type Language: Language<SyntaxKind = Self>;

	fn error() -> Self;

	/// A stable, human-readable name for this kind (e.g. `"program"`). This is the
	/// string the type-erased (weak) WIT layer exposes, so any language — built-in
	/// or plugin-provided — presents a uniform kind vocabulary across the boundary.
	fn name(&self) -> &'static str;

	/// This kind's rule id (the forward map; inverse of [`from_rule_id`](Self::from_rule_id)).
	/// Used to serialize a green tree compactly.
	///
	/// `None` means this kind has no id in the language's parse table, and so cannot be
	/// serialized — [`serialize_tree`](crate::serialize_tree) reports a
	/// [`SerializeError`](crate::SerializeError) rather than writing a placeholder. The default
	/// is `None` because the ids are assigned when the *grammar* is compiled: only the builder
	/// can generate this override.
	fn rule_id(&self) -> Option<usize> {
		None
	}

	/// The syntax kind for rule id `id` — the same map as the generated free `rule_kind`,
	/// used to rebuild a green tree from its serialized form.
	///
	/// `None` for an id this language has no kind for, so
	/// [`deserialize_tree`](crate::deserialize_tree) can reject a foreign or corrupt blob
	/// instead of silently decoding it into a tree of error nodes.
	fn from_rule_id(_id: usize) -> Option<Self>
	where
		Self: Sized,
	{
		None
	}
}
