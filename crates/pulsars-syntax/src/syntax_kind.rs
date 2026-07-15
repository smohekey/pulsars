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
	/// Used to serialize a green tree compactly. The builder generates the override; the
	/// default is the sentinel `usize::MAX`.
	fn rule_id(&self) -> usize {
		usize::MAX
	}

	/// The syntax kind for rule id `id` — the same map as the generated free `rule_kind`,
	/// used to rebuild a green tree from its serialized form. Default returns
	/// [`error`](Self::error).
	fn from_rule_id(_id: usize) -> Self
	where
		Self: Sized,
	{
		Self::error()
	}
}
