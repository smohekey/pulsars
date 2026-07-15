//! Runtime role descriptors — the *data* form of the grammar's `named()` captures.
//!
//! The generated strong Rust `ast` layer encodes roles in typed accessors. A host
//! serving the **WIT value-views** (`as-<kind>` over the weak `node`) instead needs
//! the same role information as plain data, so it can resolve a node's children by
//! kind + ordinal and build the view record dynamically. `Language::generate_ast`
//! emits a `ast_roles()` table of these for exactly that purpose.

/// How many children a role binds (mirrors the builder's `Cardinality`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleArity {
	/// Exactly one (a required child).
	One,
	/// Zero or one (an `opt(...)` child).
	Optional,
	/// Zero or more (a `repeat(...)` child, or merged same-named captures).
	Many,
}

/// One role of a syntax kind: the field name, the child kind it resolves to,
/// whether that child is a token (vs. a syntax node), its cardinality, and — for
/// single-cardinality roles sharing a target kind — the ordinal that disambiguates
/// them (e.g. `consequent` = 0th, `alternate` = 1st `statement`).
#[derive(Clone, Copy, Debug)]
pub struct RoleSpec {
	/// The WIT record field / accessor name (kebab-case).
	pub name: &'static str,
	/// The child's kind string (a rule name, or a token kind for `is_token`).
	pub target: &'static str,
	/// Whether the resolved child is a leaf token (text) rather than a syntax node.
	pub is_token: bool,
	/// Cardinality of the role.
	pub arity: RoleArity,
	/// Ordinal among same-target single-cardinality roles (ignored for `Many`).
	pub ordinal: usize,
}
