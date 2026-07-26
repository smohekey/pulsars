use std::sync::Arc;

use pulsars_syntax::{SyntaxAnchor, SyntaxRoleId, SyntaxSchemaFingerprint};

use crate::{HirStep, HirTargetId, SchemaFingerprint};

/// Structured reason that a committed lowering failed before recovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DiagnosticKind {
	/// A typed AST handle no longer resolved in its editor.
	StaleSyntax,
	/// A required generated syntax role was absent.
	MissingRole {
		/// Generated identity of the missing role.
		role: SyntaxRoleId,
	},
	/// A recursively selected target did not match after its parent committed.
	DependentNoMatch {
		/// Generated identity of the dependent target.
		target: HirTargetId,
	},
	/// An ordered structural recognition pattern mismatched after commitment.
	PatternMismatch {
		/// Generated identity of the repeated role being recognized.
		role: SyntaxRoleId,
		/// Zero-based pattern position, or the pattern length when input remained.
		pattern_index: u32,
		/// Zero-based source position at which recognition stopped.
		source_index: u32,
	},
}

/// One recovered structural lowering failure.
///
/// Presentation resolves `anchor` through a current source-location snapshot;
/// the diagnostic itself contains no rendered message or eager byte range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
	target: HirTargetId,
	path: Arc<[HirStep]>,
	anchor: SyntaxAnchor,
	kind: DiagnosticKind,
}

impl Diagnostic {
	/// Constructs one structured recovered failure.
	#[must_use]
	pub fn new(
		target: HirTargetId,
		path: impl Into<Arc<[HirStep]>>,
		anchor: SyntaxAnchor,
		kind: DiagnosticKind,
	) -> Self {
		Self {
			target,
			path: path.into(),
			anchor,
			kind,
		}
	}

	/// HIR target whose committed construction failed.
	#[must_use]
	pub const fn target(&self) -> HirTargetId {
		self.target
	}

	/// Prospective root-relative HIR occurrence path.
	#[must_use]
	pub fn path(&self) -> &[HirStep] {
		&self.path
	}

	/// Syntax occurrence at which the structural failure happened.
	#[must_use]
	pub const fn anchor(&self) -> &SyntaxAnchor {
		&self.anchor
	}

	/// Structured failure kind.
	#[must_use]
	pub const fn kind(&self) -> &DiagnosticKind {
		&self.kind
	}
}

/// Immutable recovered lowering diagnostics for one generated artifact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostics {
	hir_schema: SchemaFingerprint,
	syntax_schema: SyntaxSchemaFingerprint,
	entries: Arc<[Diagnostic]>,
}

impl Diagnostics {
	/// Constructs an empty diagnostics artifact.
	#[must_use]
	pub fn empty(hir_schema: SchemaFingerprint, syntax_schema: SyntaxSchemaFingerprint) -> Self {
		Self {
			hir_schema,
			syntax_schema,
			entries: Arc::from([]),
		}
	}

	/// Constructs immutable diagnostics from recovered failures.
	#[must_use]
	pub fn from_entries(
		hir_schema: SchemaFingerprint,
		syntax_schema: SyntaxSchemaFingerprint,
		entries: impl IntoIterator<Item = Diagnostic>,
	) -> Self {
		Self {
			hir_schema,
			syntax_schema,
			entries: entries.into_iter().collect::<Vec<_>>().into(),
		}
	}

	/// HIR schema under which every target and path was generated.
	#[must_use]
	pub const fn hir_schema(&self) -> SchemaFingerprint {
		self.hir_schema
	}

	/// Syntax schema under which every anchor was generated.
	#[must_use]
	pub const fn syntax_schema(&self) -> SyntaxSchemaFingerprint {
		self.syntax_schema
	}

	/// Number of recovered failures.
	#[must_use]
	pub fn len(&self) -> usize {
		self.entries.len()
	}

	/// Whether lowering recovered from no failures.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.entries.is_empty()
	}

	/// Iterates over recovered failures in generated execution order.
	pub fn iter(&self) -> std::slice::Iter<'_, Diagnostic> {
		self.entries.iter()
	}
}

impl<'a> IntoIterator for &'a Diagnostics {
	type Item = &'a Diagnostic;
	type IntoIter = std::slice::Iter<'a, Diagnostic>;

	fn into_iter(self) -> Self::IntoIter {
		self.iter()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::HirFieldId;

	#[test]
	fn diagnostics_are_structured_immutable_artifacts() {
		let hir_schema = SchemaFingerprint::new([1; 32]);
		let syntax_schema = SyntaxSchemaFingerprint::new([2; 32]);
		let anchor = SyntaxAnchor::root();
		let path = [HirStep::new(HirFieldId::new(3), 1)];
		let diagnostic = Diagnostic::new(
			HirTargetId::new(4),
			path,
			anchor.clone(),
			DiagnosticKind::MissingRole {
				role: SyntaxRoleId::new(7),
			},
		);
		let diagnostics = Diagnostics::from_entries(hir_schema, syntax_schema, [diagnostic.clone()]);

		assert_eq!(diagnostics.hir_schema(), hir_schema);
		assert_eq!(diagnostics.syntax_schema(), syntax_schema);
		assert_eq!(diagnostics.len(), 1);
		assert_eq!(diagnostics.iter().next(), Some(&diagnostic));
		assert_eq!(diagnostic.target(), HirTargetId::new(4));
		assert_eq!(diagnostic.path(), path);
		assert_eq!(diagnostic.anchor(), &anchor);
		assert!(matches!(
			diagnostic.kind(),
			DiagnosticKind::MissingRole { role }
				if *role == SyntaxRoleId::new(7)
		));

		assert!(Diagnostics::empty(hir_schema, syntax_schema).is_empty());
	}
}
