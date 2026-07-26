use std::{fmt, marker::PhantomData};

use crate::{AstNode, SyntaxRoleId};

/// The cardinality of a generated syntax role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cardinality {
	/// Exactly one value.
	One,
	/// Zero or one values.
	Optional,
	/// Zero or more values.
	Many,
}

impl fmt::Display for Cardinality {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter.write_str(match self {
			Self::One => "one",
			Self::Optional => "optional",
			Self::Many => "many",
		})
	}
}

/// Type-level cardinality used by generated symbolic role methods.
pub trait CardinalityMarker: 'static {
	/// Runtime value corresponding to this marker.
	const CARDINALITY: Cardinality;
}

/// A singular source role.
pub enum One {}

impl CardinalityMarker for One {
	const CARDINALITY: Cardinality = Cardinality::One;
}

/// An optional source role.
pub enum Optional {}

impl CardinalityMarker for Optional {
	const CARDINALITY: Cardinality = Cardinality::Optional;
}

/// A repeated source role.
pub enum Many {}

impl CardinalityMarker for Many {
	const CARDINALITY: Cardinality = Cardinality::Many;
}

/// Target descriptor for a generated AST role.
pub trait RoleTarget: 'static {}

/// A generated role selecting AST nodes or a syntax category.
pub struct NodeRoleTarget<Node: AstNode>(PhantomData<fn() -> Node>);

impl<Node: AstNode> RoleTarget for NodeRoleTarget<Node> {}

/// A generated role selecting source tokens.
pub struct TokenRoleTarget;

impl RoleTarget for TokenRoleTarget {}

/// Static description implemented by one generated type per grammar role.
pub trait AstRole: 'static {
	/// AST node type on which the role is defined.
	type Owner: AstNode;

	/// Whether this role selects nodes or tokens, including its node type.
	type Target: RoleTarget;

	/// Grammar-declared role cardinality.
	type Cardinality: CardinalityMarker;

	/// Stable grammar-defined role name.
	const NAME: &'static str;

	/// Exact Rust identifier emitted for this role's marker type.
	const RUST_NAME: &'static str;

	/// Canonical schema-scoped identity of this role.
	const ID: SyntaxRoleId;
}

/// Receiver-specific interpretation of one generated grammar role.
///
/// Generated role extension traits call this operation. Runtime AST nodes
/// resolve their role through the syntax tree, while symbolic inputs record
/// the same statically described projection in a lowering plan.
pub trait RoleSource<Role: AstRole> {
	/// Result chosen by this receiver for `Role`.
	type Output;

	/// Projects `Role` from this receiver.
	#[doc(hidden)]
	fn role(&self) -> Self::Output;
}
