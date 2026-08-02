use std::{error::Error, fmt, sync::Arc};

use pulsars_syntax::{SyntaxAnchor, SyntaxSchemaFingerprint};

use crate::{ContentId, SchemaFingerprint, SemanticEncoder};

const ORIGINS_CONTENT_DOMAIN: &[u8] = b"pulsars-hir/origins/v1";

/// Schema-scoped numeric identity of one generated HIR target.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HirTargetId(u32);

impl HirTargetId {
	/// Constructs an erased target identity from its generated discriminant.
	#[must_use]
	pub const fn new(value: u32) -> Self {
		Self(value)
	}

	/// Returns the generated discriminant.
	#[must_use]
	pub const fn get(self) -> u32 {
		self.0
	}
}

/// Schema-scoped numeric identity of one generated HIR product field.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HirFieldId(u32);

impl HirFieldId {
	/// Constructs an erased field identity from its generated discriminant.
	#[must_use]
	pub const fn new(value: u32) -> Self {
		Self(value)
	}

	/// Returns the generated discriminant.
	#[must_use]
	pub const fn get(self) -> u32 {
		self.0
	}
}

/// One step through a logical generated HIR occurrence.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HirStep {
	/// Generated identity of the product field followed at this step.
	pub field: HirFieldId,
	/// Occurrence index. Singular and present optional fields use zero.
	pub index: u32,
}

impl HirStep {
	/// Constructs one field-relative HIR step.
	#[must_use]
	pub const fn new(field: HirFieldId, index: u32) -> Self {
		Self { field, index }
	}
}

/// Why a semantic occurrence was constructed without a direct source match.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SyntheticReason {
	/// Construction recovered from a committed lowering failure.
	Recovered,
	/// The language deliberately generated the occurrence.
	Generated,
}

/// Source contribution of one semantic HIR occurrence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Origin {
	/// One syntax occurrence directly produced the value.
	Direct(SyntaxAnchor),
	/// Several syntax occurrences jointly produced the value.
	Composite(Arc<[SyntaxAnchor]>),
	/// The value was generated or recovered from contributing syntax.
	Synthetic {
		/// Syntax occurrences that explain the synthetic value.
		anchors: Arc<[SyntaxAnchor]>,
		/// Why direct construction was not possible.
		reason: SyntheticReason,
	},
}

impl Origin {
	/// Constructs an origin from one direct syntax occurrence.
	#[must_use]
	pub fn direct(anchor: SyntaxAnchor) -> Self {
		Self::Direct(anchor)
	}

	/// Constructs a canonical origin from several contributing occurrences.
	///
	/// Duplicate anchors are removed. A single distinct anchor canonicalizes to
	/// [`Origin::Direct`].
	pub fn composite(anchors: impl IntoIterator<Item = SyntaxAnchor>) -> Result<Self, OriginError> {
		let anchors = canonical_anchors(anchors)?;
		if anchors.len() == 1 {
			return Ok(Self::Direct(anchors[0].clone()));
		}
		Ok(Self::Composite(anchors))
	}

	/// Constructs a canonical synthetic origin.
	///
	/// At least one contributing occurrence is required and duplicate anchors
	/// are removed.
	pub fn synthetic(
		anchors: impl IntoIterator<Item = SyntaxAnchor>,
		reason: SyntheticReason,
	) -> Result<Self, OriginError> {
		Ok(Self::Synthetic {
			anchors: canonical_anchors(anchors)?,
			reason,
		})
	}

	/// Borrows every syntax occurrence contributing to this origin.
	#[must_use]
	pub fn anchors(&self) -> &[SyntaxAnchor] {
		match self {
			Self::Direct(anchor) => std::slice::from_ref(anchor),
			Self::Composite(anchors) | Self::Synthetic { anchors, .. } => anchors,
		}
	}

	fn canonicalize(self) -> Result<Self, OriginError> {
		match self {
			Self::Direct(_) => Ok(self),
			Self::Composite(anchors) => Self::composite(anchors.iter().cloned()),
			Self::Synthetic { anchors, reason } => Self::synthetic(anchors.iter().cloned(), reason),
		}
	}
}

fn canonical_anchors(
	anchors: impl IntoIterator<Item = SyntaxAnchor>,
) -> Result<Arc<[SyntaxAnchor]>, OriginError> {
	let mut anchors = anchors.into_iter().collect::<Vec<_>>();
	anchors.sort_unstable();
	anchors.dedup();
	if anchors.is_empty() {
		return Err(OriginError::EmptyAnchors);
	}
	Ok(anchors.into())
}

/// An origin cannot explain a semantic occurrence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OriginError {
	/// Composite and synthetic origins require at least one syntax anchor.
	EmptyAnchors,
}

impl fmt::Display for OriginError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::EmptyAnchors => formatter.write_str("an origin requires at least one syntax anchor"),
		}
	}
}

impl Error for OriginError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ArtifactSchemas {
	hir: SchemaFingerprint,
	syntax: SyntaxSchemaFingerprint,
}

/// Immutable source origins for the logical occurrences in one lowered HIR.
///
/// The public model is a root-relative [`HirStep`] path. Internally, branches
/// share complete child subtrees, so prefixing a dependent lowering does not
/// rewrite its descendants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Origins {
	schemas: Arc<ArtifactSchemas>,
	root: Arc<OriginNode>,
}

#[derive(Debug, Eq, PartialEq)]
struct OriginNode {
	origin: Option<Origin>,
	children: Arc<[OriginEdge]>,
}

#[derive(Debug, Eq, PartialEq)]
struct OriginEdge {
	step: HirStep,
	child: Arc<OriginNode>,
}

impl Origins {
	/// Constructs an origin tree containing only a required root origin.
	pub fn new(
		hir_schema: SchemaFingerprint,
		syntax_schema: SyntaxSchemaFingerprint,
		root: Origin,
	) -> Result<Self, OriginsError> {
		Self::branch(hir_schema, syntax_schema, root, [])
	}

	/// Joins logical child subtrees below one required root origin.
	///
	/// Children are sorted canonically. Duplicate steps and either kind of
	/// schema mismatch are rejected. Each accepted child's physical root is
	/// reused directly.
	pub fn branch(
		hir_schema: SchemaFingerprint,
		syntax_schema: SyntaxSchemaFingerprint,
		root: Origin,
		children: impl IntoIterator<Item = (HirStep, Origins)>,
	) -> Result<Self, OriginsError> {
		let root = root.canonicalize().map_err(OriginsError::InvalidOrigin)?;
		let schemas = ArtifactSchemas {
			hir: hir_schema,
			syntax: syntax_schema,
		};
		let mut children = children.into_iter().collect::<Vec<_>>();
		children.sort_unstable_by_key(|(step, _)| *step);

		let mut edges = Vec::<OriginEdge>::with_capacity(children.len());
		for (index, (step, child)) in children.into_iter().enumerate() {
			if index > 0 && edges[index - 1].step == step {
				return Err(OriginsError::DuplicateStep(step));
			}
			if child.schemas.hir != hir_schema {
				return Err(OriginsError::HirSchemaMismatch {
					expected: hir_schema,
					actual: child.schemas.hir,
				});
			}
			if child.schemas.syntax != syntax_schema {
				return Err(OriginsError::SyntaxSchemaMismatch {
					expected: syntax_schema,
					actual: child.schemas.syntax,
				});
			}
			edges.push(OriginEdge {
				step,
				child: child.root,
			});
		}

		Ok(Self {
			schemas: Arc::new(schemas),
			root: Arc::new(OriginNode {
				origin: Some(root),
				children: edges.into(),
			}),
		})
	}

	/// HIR schema under which every path in this artifact was generated.
	#[must_use]
	pub fn hir_schema(&self) -> SchemaFingerprint {
		self.schemas.hir
	}

	/// Syntax schema under which every anchor in this artifact was generated.
	#[must_use]
	pub fn syntax_schema(&self) -> SyntaxSchemaFingerprint {
		self.schemas.syntax
	}

	/// Returns the most specific origin known for `path`.
	///
	/// Lookup is total: if an exact occurrence has no entry, its nearest
	/// recorded ancestor is returned, ultimately falling back to the required
	/// root origin.
	#[must_use]
	pub fn origin(&self, path: &[HirStep]) -> &Origin {
		let mut node = self.root.as_ref();
		let mut nearest = node
			.origin
			.as_ref()
			.expect("Origins constructors always assign a root origin");

		for step in path {
			let Ok(index) = node.children.binary_search_by_key(step, |edge| edge.step) else {
				break;
			};
			node = node.children[index].child.as_ref();
			if let Some(origin) = &node.origin {
				nearest = origin;
			}
		}

		nearest
	}

	/// Returns the origin recorded exactly at `path`, or `None` if none was.
	///
	/// Unlike [`Self::origin`], this does not fall back to an ancestor. Every
	/// step in `path` must be present, and the occurrence it names must have its
	/// own recorded origin. A wrong field, out-of-range index, absent optional
	/// occurrence, or path continuing past a leaf returns `None`. An empty path
	/// returns the required root origin.
	#[must_use]
	pub fn origin_exact(&self, path: &[HirStep]) -> Option<&Origin> {
		let mut node = self.root.as_ref();
		for step in path {
			let index = node
				.children
				.binary_search_by_key(step, |edge| edge.step)
				.ok()?;
			node = node.children[index].child.as_ref();
		}
		node.origin.as_ref()
	}

	/// Returns the allocation-independent content identity of this origin tree.
	///
	/// Both generated schemas, every logical HIR path, and every contributing
	/// syntax anchor participate. Physical `Arc` sharing does not.
	#[must_use]
	pub fn content_id(&self) -> ContentId {
		let mut encoder = SemanticEncoder::new(self.schemas.hir);
		encoder.bytes(ORIGINS_CONTENT_DOMAIN);
		encoder.bytes(self.schemas.syntax.as_bytes());
		encode_origin_node(&self.root, &mut encoder);
		encoder.finish()
	}
}

fn encode_origin_node(node: &OriginNode, encoder: &mut SemanticEncoder) {
	match &node.origin {
		Some(origin) => {
			encoder.u8(1);
			encode_origin(origin, encoder);
		}
		None => encoder.u8(0),
	}
	encoder.u64(node.children.len() as u64);
	for edge in node.children.iter() {
		encode_hir_step(edge.step, encoder);
		encode_origin_node(&edge.child, encoder);
	}
}

fn encode_origin(origin: &Origin, encoder: &mut SemanticEncoder) {
	match origin {
		Origin::Direct(anchor) => {
			encoder.u8(0);
			encode_syntax_anchor(anchor, encoder);
		}
		Origin::Composite(anchors) => {
			encoder.u8(1);
			encode_syntax_anchors(anchors, encoder);
		}
		Origin::Synthetic { anchors, reason } => {
			encoder.u8(2);
			encoder.u8(match reason {
				SyntheticReason::Recovered => 0,
				SyntheticReason::Generated => 1,
			});
			encode_syntax_anchors(anchors, encoder);
		}
	}
}

fn encode_syntax_anchors(anchors: &[SyntaxAnchor], encoder: &mut SemanticEncoder) {
	encoder.u64(anchors.len() as u64);
	for anchor in anchors {
		encode_syntax_anchor(anchor, encoder);
	}
}

pub(crate) fn encode_syntax_anchor(anchor: &SyntaxAnchor, encoder: &mut SemanticEncoder) {
	encoder.u64(anchor.steps().len() as u64);
	for step in anchor.steps() {
		encoder.u32(step.role.get());
		encoder.u32(step.index);
	}
}

pub(crate) fn encode_hir_steps(steps: &[HirStep], encoder: &mut SemanticEncoder) {
	encoder.u64(steps.len() as u64);
	for step in steps {
		encode_hir_step(*step, encoder);
	}
}

fn encode_hir_step(step: HirStep, encoder: &mut SemanticEncoder) {
	encoder.u32(step.field.get());
	encoder.u32(step.index);
}

/// An immutable origin tree could not be constructed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OriginsError {
	/// The supplied root origin was not valid.
	InvalidOrigin(OriginError),
	/// Two child subtrees occupied the same logical occurrence.
	DuplicateStep(HirStep),
	/// A child was generated from a different HIR schema.
	HirSchemaMismatch {
		/// Schema required by the new parent.
		expected: SchemaFingerprint,
		/// Schema carried by the child.
		actual: SchemaFingerprint,
	},
	/// A child refers to anchors from a different syntax schema.
	SyntaxSchemaMismatch {
		/// Schema required by the new parent.
		expected: SyntaxSchemaFingerprint,
		/// Schema carried by the child.
		actual: SyntaxSchemaFingerprint,
	},
}

impl fmt::Display for OriginsError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::InvalidOrigin(error) => error.fmt(formatter),
			Self::DuplicateStep(step) => write!(formatter, "duplicate HIR origin step: {step:?}"),
			Self::HirSchemaMismatch { expected, actual } => {
				write!(
					formatter,
					"HIR schema mismatch: expected {expected:?}, got {actual:?}"
				)
			}
			Self::SyntaxSchemaMismatch { expected, actual } => {
				write!(
					formatter,
					"syntax schema mismatch: expected {expected}, got {actual}"
				)
			}
		}
	}
}

impl Error for OriginsError {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		match self {
			Self::InvalidOrigin(error) => Some(error),
			_ => None,
		}
	}
}

/// One semantic value paired with its required occurrence origins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lowered<T> {
	value: T,
	origins: Origins,
}

impl<T> Lowered<T> {
	/// Pairs a semantic value with origins containing its required root entry.
	#[must_use]
	pub fn new(value: T, origins: Origins) -> Self {
		Self { value, origins }
	}

	/// Borrows the semantic value.
	#[must_use]
	pub const fn value(&self) -> &T {
		&self.value
	}

	/// Borrows the occurrence origins.
	#[must_use]
	pub const fn origins(&self) -> &Origins {
		&self.origins
	}

	/// Discards provenance and returns the semantic value.
	#[must_use]
	pub fn into_value(self) -> T {
		self.value
	}

	/// Separates the semantic value from its occurrence origins.
	#[must_use]
	pub fn into_parts(self) -> (T, Origins) {
		(self.value, self.origins)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn schemas() -> (SchemaFingerprint, SyntaxSchemaFingerprint) {
		(
			SchemaFingerprint::new([1; 32]),
			SyntaxSchemaFingerprint::new([2; 32]),
		)
	}

	fn anchor(role: u32, index: u32) -> SyntaxAnchor {
		SyntaxAnchor::root().child(pulsars_syntax::SyntaxRoleId::new(role), index)
	}

	#[test]
	fn origins_are_canonicalized() {
		let first = anchor(2, 0);
		let second = anchor(1, 0);
		let origin =
			Origin::composite([first.clone(), second.clone(), first]).expect("nonempty origin");

		assert_eq!(origin.anchors(), &[second, anchor(2, 0)]);
		assert_eq!(
			Origin::composite([anchor(1, 0)]).unwrap(),
			Origin::Direct(anchor(1, 0))
		);
		assert_eq!(
			Origin::synthetic([], SyntheticReason::Generated),
			Err(OriginError::EmptyAnchors)
		);
	}

	#[test]
	fn sparse_lookup_uses_the_nearest_recorded_ancestor() {
		let (hir_schema, syntax_schema) = schemas();
		let field = HirFieldId::new(4);
		let child = Origins::new(hir_schema, syntax_schema, Origin::direct(anchor(8, 0))).unwrap();
		let origins = Origins::branch(
			hir_schema,
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
			[(HirStep::new(field, 2), child)],
		)
		.unwrap();

		assert_eq!(
			origins.origin(&[HirStep::new(field, 2)]),
			&Origin::direct(anchor(8, 0))
		);
		assert_eq!(
			origins.origin(&[HirStep::new(field, 2), HirStep::new(field, 7)]),
			&Origin::direct(anchor(8, 0))
		);
		assert_eq!(
			origins.origin(&[HirStep::new(field, 3)]),
			&Origin::direct(SyntaxAnchor::root())
		);
	}

	#[test]
	fn exact_lookup_requires_a_fully_recorded_path() {
		let (hir_schema, syntax_schema) = schemas();
		let field = HirFieldId::new(4);
		let root_origin = Origin::direct(SyntaxAnchor::root());
		let child_origin = Origin::direct(anchor(8, 0));
		let child = Origins::new(hir_schema, syntax_schema, child_origin.clone()).unwrap();
		let origins = Origins::branch(
			hir_schema,
			syntax_schema,
			root_origin.clone(),
			[(HirStep::new(field, 2), child)],
		)
		.unwrap();

		let child_path = [HirStep::new(field, 2)];
		assert_eq!(origins.origin_exact(&child_path), Some(&child_origin));
		assert_eq!(
			origins.origin_exact(&child_path),
			Some(origins.origin(&child_path))
		);

		let sibling_path = [HirStep::new(field, 3)];
		assert_eq!(origins.origin_exact(&sibling_path), None);
		assert_eq!(origins.origin(&sibling_path), &root_origin);

		let path_past_child = [HirStep::new(field, 2), HirStep::new(field, 7)];
		assert_eq!(origins.origin_exact(&path_past_child), None);
		assert_eq!(origins.origin(&path_past_child), &child_origin);

		assert_eq!(origins.origin_exact(&[]), Some(&root_origin));
	}

	#[test]
	fn branches_sort_share_and_validate_children() {
		let (hir_schema, syntax_schema) = schemas();
		let child = Origins::new(hir_schema, syntax_schema, Origin::direct(anchor(5, 0))).unwrap();
		let child_root = Arc::clone(&child.root);
		let first = HirStep::new(HirFieldId::new(1), 0);
		let second = HirStep::new(HirFieldId::new(0), 4);
		let origins = Origins::branch(
			hir_schema,
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
			[(first, child.clone()), (second, child.clone())],
		)
		.unwrap();

		assert_eq!(origins.root.children[0].step, second);
		assert!(Arc::ptr_eq(&origins.root.children[0].child, &child_root));
		assert_eq!(
			Origins::branch(
				hir_schema,
				syntax_schema,
				Origin::direct(SyntaxAnchor::root()),
				[(first, child.clone()), (first, child.clone())],
			),
			Err(OriginsError::DuplicateStep(first))
		);

		let other_hir = Origins::new(
			SchemaFingerprint::new([9; 32]),
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
		)
		.unwrap();
		assert!(matches!(
			Origins::branch(
				hir_schema,
				syntax_schema,
				Origin::direct(SyntaxAnchor::root()),
				[(first, other_hir)]
			),
			Err(OriginsError::HirSchemaMismatch { .. })
		));

		let other_syntax = Origins::new(
			hir_schema,
			SyntaxSchemaFingerprint::new([9; 32]),
			Origin::direct(SyntaxAnchor::root()),
		)
		.unwrap();
		assert!(matches!(
			Origins::branch(
				hir_schema,
				syntax_schema,
				Origin::direct(SyntaxAnchor::root()),
				[(first, other_syntax)]
			),
			Err(OriginsError::SyntaxSchemaMismatch { .. })
		));
	}

	#[test]
	fn origin_content_is_canonical_and_allocation_independent() {
		let (hir_schema, syntax_schema) = schemas();
		let child = Origins::new(hir_schema, syntax_schema, Origin::direct(anchor(5, 0))).unwrap();
		let first = HirStep::new(HirFieldId::new(1), 0);
		let second = HirStep::new(HirFieldId::new(0), 4);
		let left = Origins::branch(
			hir_schema,
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
			[(first, child.clone()), (second, child.clone())],
		)
		.unwrap();
		let reordered = Origins::branch(
			hir_schema,
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
			[(second, child.clone()), (first, child)],
		)
		.unwrap();
		let changed = Origins::new(hir_schema, syntax_schema, Origin::direct(anchor(6, 0))).unwrap();

		assert_eq!(left.content_id(), reordered.content_id());
		assert_eq!(left.content_id(), left.clone().content_id());
		assert_ne!(left.content_id(), changed.content_id());
	}

	#[test]
	fn lowered_exposes_only_explicit_value_and_origin_operations() {
		let (hir_schema, syntax_schema) = schemas();
		let origins = Origins::new(
			hir_schema,
			syntax_schema,
			Origin::direct(SyntaxAnchor::root()),
		)
		.unwrap();
		let lowered = Lowered::new(String::from("value"), origins.clone());

		assert_eq!(lowered.value(), "value");
		assert_eq!(lowered.origins(), &origins);
		assert_eq!(
			lowered.into_parts(),
			(String::from("value"), origins.clone())
		);
		assert_eq!(Lowered::new(7, origins).into_value(), 7);
	}
}
