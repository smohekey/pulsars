use crate::{Handle, Language, Syntax, SyntaxKind};

/// Stable, generated identity for an AST node or category type.
///
/// Lowering plans are built by a host build script and later generate code for
/// the target crate. Consequently, they record this identity rather than a
/// host-only [`std::any::TypeId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AstTypeId {
	/// The generated syntax language containing the type.
	pub language: &'static str,
	/// The grammar-defined name of the node or category.
	pub name: &'static str,
}

impl AstTypeId {
	/// Creates a stable AST type identity.
	#[must_use]
	pub const fn new(language: &'static str, name: &'static str) -> Self {
		Self { language, name }
	}
}

/// A generated typed AST node or category.
///
/// Generated node wrappers use a language-specific syntax kind and editor,
/// while consumers such as lowering builders can depend on the shared stable
/// identity without knowing either concrete type.
pub trait AstNode: Sized + 'static {
	/// The generated syntax language containing this AST type.
	type Language: Language<SyntaxKind = Self::Kind>;

	/// The generated language's syntax-kind type.
	type Kind: SyntaxKind<Language = Self::Language>;

	/// The generated language's shared editor type.
	type Editor;

	/// Stable identity of this generated AST type.
	const AST_TYPE: AstTypeId;

	/// Exact Rust identifier emitted for this AST type.
	const RUST_NAME: &'static str;

	/// Whether `kind` can be represented by this node or category type.
	fn matches_kind(kind: Self::Kind) -> bool;

	/// Casts an editor handle to this node or category type.
	fn cast(editor: &Self::Editor, handle: Handle) -> Option<Self>;

	/// Stable editor handle of this runtime AST value.
	fn handle(&self) -> Handle;

	/// Shared editor containing this runtime AST value.
	fn editor(&self) -> &Self::Editor;

	/// Captures this value's current immutable green subtree.
	///
	/// Returns `None` when the editor handle became stale after an edit.
	fn syntax(&self) -> Option<Syntax<Self::Language>>;
}
