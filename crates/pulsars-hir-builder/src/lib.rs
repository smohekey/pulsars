//! Build-time construction of typed, language-agnostic lowering plans.
//!
//! The API mirrors `pulsars-syntax-builder`: a Rust function defines one
//! string-named target with [`lowering`], and [`LoweringPlan::build`] resolves
//! the graph reachable from a chosen root into an inspectable [`Hir`].

use std::{
	any::Any,
	cell::RefCell,
	collections::{HashMap, HashSet},
	fmt,
	marker::PhantomData,
	rc::{Rc, Weak},
};

use impl_trait_for_tuples::impl_for_tuples;
pub use pulsars_syntax::{
	AstNode, AstRole, AstTypeId, Cardinality, CardinalityMarker, Many, NodeRoleTarget, One, Optional,
	RoleSource, RoleTarget, TokenRoleTarget,
};
use scoped_tls_hkt::scoped_thread_local;
use thiserror::Error;

mod codegen;

scoped_thread_local!(static CURRENT_PLAN: PlanContext);

/// Builds a first-class lowering plan.
pub struct LoweringPlan;

impl LoweringPlan {
	/// Runs `configure` in an isolated, memoizing lowering context.
	///
	/// The resulting [`Hir`] contains only targets reachable from the selected
	/// root. The configuration value is available through [`with_config`].
	pub fn build<Config, Complete>(
		config: Config,
		configure: impl FnOnce(HirBuilder) -> Complete,
	) -> Result<Hir, HirError>
	where
		Config: 'static,
		Complete: CompleteHirBuilder,
	{
		let context = PlanContext::new(config);

		CURRENT_PLAN.set(&context, || {
			let (name, root) = configure(HirBuilder::new()).complete();
			context.resolve(name, root)
		})
	}
}

/// Reads the configuration passed to the current [`LoweringPlan::build`].
///
/// # Panics
///
/// Panics when called outside a lowering-plan build or when `Config` is not
/// the type supplied to that build.
pub fn with_config<Config: 'static, Output>(read: impl FnOnce(&Config) -> Output) -> Output {
	CURRENT_PLAN.with(|context| {
		let config = context
			.config
			.downcast_ref::<Config>()
			.expect("lowering-plan configuration type mismatch");
		read(config)
	})
}

/// Defines or refers to one string-named HIR target.
///
/// Repeated calls using the same name and input type return the same handle.
/// The handle is installed before `define` runs, so definitions may recurse.
pub fn lowering<T, Body>(name: impl Into<String>, define: impl FnOnce(Input<T>) -> Body) -> Lowering
where
	T: AstNode,
	Body: IntoLoweringBody,
{
	CURRENT_PLAN.with(|context| context.lowering(name.into(), define))
}

/// Starts a product definition with one named field.
pub fn named(name: impl Into<String>, value: Value) -> Fields {
	Fields {
		fields: vec![FieldExpression {
			name: name.into(),
			value,
		}],
	}
}

/// Defines an ordered category from independently named member targets.
pub fn category(members: impl LoweringMembers) -> Category {
	Category {
		members: members
			.into_members()
			.into_iter()
			.map(|member| member.reference())
			.collect(),
	}
}

/// A non-generic handle to one named lowering target.
#[derive(Clone)]
pub struct Lowering(Rc<LoweringData>);

impl Lowering {
	/// The language-defined target name.
	#[must_use]
	pub fn name(&self) -> &str {
		&self.0.name
	}

	/// The generated syntax type accepted by the target.
	#[must_use]
	pub fn input_type(&self) -> AstTypeId {
		self.0.input_type
	}

	fn reference(&self) -> LoweringRef {
		LoweringRef {
			name: self.0.name.clone(),
			data: Rc::downgrade(&self.0),
		}
	}
}

impl fmt::Debug for Lowering {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("Lowering")
			.field("name", &self.name())
			.field("input_type", &self.input_type())
			.finish_non_exhaustive()
	}
}

struct LoweringData {
	name: String,
	input_type: AstTypeId,
	body: RefCell<Option<BodyKind>>,
}

#[derive(Clone)]
struct LoweringRef {
	name: String,
	data: Weak<LoweringData>,
}

impl LoweringRef {
	fn upgrade(&self) -> Result<Lowering, HirError> {
		self
			.data
			.upgrade()
			.map(Lowering)
			.ok_or_else(|| HirError::UnboundTarget {
				target: self.name.clone(),
			})
	}
}

/// A symbolic syntax input passed to a lowering definition.
///
/// Generated extension traits add grammar-role methods to particular
/// `Input<ast::Type>` instantiations through [`RoleSource`].
pub struct Input<T: AstNode> {
	_marker: PhantomData<fn() -> T>,
}

impl<T: AstNode> Clone for Input<T> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<T: AstNode> Copy for Input<T> {}

impl<T: AstNode> Input<T> {
	fn new() -> Self {
		Self {
			_marker: PhantomData,
		}
	}
}

impl<Owner, Role> RoleSource<Role> for Input<Owner>
where
	Owner: AstNode,
	Role: AstRole<Owner = Owner>,
	Role::Target: SymbolicRoleTarget<Role::Cardinality>,
{
	type Output = <Role::Target as SymbolicRoleTarget<Role::Cardinality>>::Output;

	fn role(&self) -> Self::Output {
		<Role::Target as SymbolicRoleTarget<Role::Cardinality>>::select(Role::NAME)
	}
}

/// Maps a generated role target to its symbolic lowering selection.
#[doc(hidden)]
pub trait SymbolicRoleTarget<RoleCardinality>: RoleTarget
where
	RoleCardinality: CardinalityMarker,
{
	/// Symbolic selection produced for this target and cardinality.
	type Output;

	/// Creates the selection for a stable generated role name.
	fn select(role: &'static str) -> Self::Output;
}

impl<Node, RoleCardinality> SymbolicRoleTarget<RoleCardinality> for NodeRoleTarget<Node>
where
	Node: AstNode,
	RoleCardinality: CardinalityMarker,
{
	type Output = Nodes<Node, RoleCardinality>;

	fn select(role: &'static str) -> Self::Output {
		Nodes {
			role: role.to_owned(),
			_marker: PhantomData,
		}
	}
}

impl<RoleCardinality> SymbolicRoleTarget<RoleCardinality> for TokenRoleTarget
where
	RoleCardinality: CardinalityMarker,
{
	type Output = Tokens<RoleCardinality>;

	fn select(role: &'static str) -> Self::Output {
		Tokens {
			role: role.to_owned(),
			_marker: PhantomData,
		}
	}
}

/// A symbolic selection of AST nodes from a generated source role.
pub struct Nodes<T: AstNode, C: CardinalityMarker> {
	role: String,
	_marker: PhantomData<fn() -> (T, C)>,
}

impl<T: AstNode, C: CardinalityMarker> Nodes<T, C> {
	/// Lowers every selected node through `target`.
	#[must_use]
	pub fn lower_with(self, target: Lowering) -> Value {
		Value(ValueKind::Target {
			role: self.role,
			source_type: T::AST_TYPE,
			target: target.reference(),
			cardinality: C::CARDINALITY,
		})
	}
}

/// A symbolic selection of source tokens from a generated source role.
pub struct Tokens<C: CardinalityMarker> {
	role: String,
	_marker: PhantomData<fn() -> C>,
}

impl<C: CardinalityMarker> Tokens<C> {
	/// Extracts source spelling as a generated HIR text field.
	#[must_use]
	pub fn text(self) -> Value {
		Value(ValueKind::Text {
			role: self.role,
			cardinality: C::CARDINALITY,
		})
	}
}

/// An opaque field construction produced by a typed source selection.
pub struct Value(ValueKind);

enum ValueKind {
	Target {
		role: String,
		source_type: AstTypeId,
		target: LoweringRef,
		cardinality: Cardinality,
	},
	Text {
		role: String,
		cardinality: Cardinality,
	},
}

/// An accumulated product definition.
#[must_use]
pub struct Fields {
	fields: Vec<FieldExpression>,
}

impl Fields {
	/// Appends a sibling field to the current product.
	pub fn named(mut self, name: impl Into<String>, value: Value) -> Self {
		self.fields.push(FieldExpression {
			name: name.into(),
			value,
		});
		self
	}
}

struct FieldExpression {
	name: String,
	value: Value,
}

/// An ordered category definition.
#[must_use]
pub struct Category {
	members: Vec<LoweringRef>,
}

/// Tuple conversion used by [`category`].
pub trait LoweringMembers {
	#[doc(hidden)]
	fn into_members(self) -> Vec<Lowering>;
}

#[impl_for_tuples(1, 16)]
#[tuple_types_custom_trait_bound(Into<Lowering>)]
impl LoweringMembers for Tuple {
	// The pushes are generated by `for_tuples!`, one per tuple element, so there
	// is no literal element list for `vec![]` to hold.
	#[allow(clippy::vec_init_then_push)]
	fn into_members(self) -> Vec<Lowering> {
		let mut members = Vec::new();
		for_tuples!(#(members.push(Tuple.into());)*);
		members
	}
}

/// Conversion accepted as the body of [`lowering`].
pub trait IntoLoweringBody: private::Sealed {
	#[doc(hidden)]
	fn into_lowering_body(self) -> LoweringBody;
}

impl IntoLoweringBody for Fields {
	fn into_lowering_body(self) -> LoweringBody {
		LoweringBody(BodyKind::Product(self.fields))
	}
}

impl IntoLoweringBody for Category {
	fn into_lowering_body(self) -> LoweringBody {
		LoweringBody(BodyKind::Category(self.members))
	}
}

mod private {
	pub trait Sealed {}

	impl Sealed for super::Fields {}
	impl Sealed for super::Category {}
}

/// Opaque lowering body used by the sealed [`IntoLoweringBody`] protocol.
#[doc(hidden)]
pub struct LoweringBody(BodyKind);

enum BodyKind {
	Product(Vec<FieldExpression>),
	Category(Vec<LoweringRef>),
}

struct PlanContext {
	config: Box<dyn Any>,
	targets: RefCell<HashMap<String, Lowering>>,
	errors: RefCell<Vec<HirError>>,
}

impl PlanContext {
	fn new<Config: 'static>(config: Config) -> Self {
		Self {
			config: Box::new(config),
			targets: RefCell::new(HashMap::new()),
			errors: RefCell::new(Vec::new()),
		}
	}

	fn lowering<T, Body>(&self, name: String, define: impl FnOnce(Input<T>) -> Body) -> Lowering
	where
		T: AstNode,
		Body: IntoLoweringBody,
	{
		if name.is_empty() {
			self.errors.borrow_mut().push(HirError::EmptyTargetName);
		}

		if let Some(existing) = self.targets.borrow().get(&name).cloned() {
			if existing.input_type() != T::AST_TYPE {
				self
					.errors
					.borrow_mut()
					.push(HirError::IncompatibleTargetInput {
						target: name,
						first: existing.input_type(),
						second: T::AST_TYPE,
					});
			}
			return existing;
		}

		let target = Lowering(Rc::new(LoweringData {
			name: name.clone(),
			input_type: T::AST_TYPE,
			body: RefCell::new(None),
		}));

		self.targets.borrow_mut().insert(name, target.clone());
		let body = define(Input::new()).into_lowering_body().0;
		let previous = target.0.body.replace(Some(body));
		if previous.is_some() {
			self
				.errors
				.borrow_mut()
				.push(HirError::DuplicateTargetDefinition {
					target: target.name().to_owned(),
				});
		}

		target
	}

	fn resolve(&self, name: String, root: Lowering) -> Result<Hir, HirError> {
		if name.is_empty() {
			self.errors.borrow_mut().push(HirError::EmptyHirName);
		}

		if let Some(error) = self.errors.borrow_mut().drain(..).next() {
			return Err(error);
		}

		let mut reachable = vec![root];
		let mut ids = HashMap::new();
		ids.insert(pointer_key(&reachable[0]), TargetId(0));

		let mut cursor = 0;
		while cursor < reachable.len() {
			let target = &reachable[cursor];
			let body = target
				.0
				.body
				.borrow()
				.as_ref()
				.ok_or_else(|| HirError::UnboundTarget {
					target: target.name().to_owned(),
				})?
				.references();

			for reference in body {
				let dependency = reference.upgrade()?;
				let key = pointer_key(&dependency);
				if let std::collections::hash_map::Entry::Vacant(entry) = ids.entry(key) {
					let id = TargetId(reachable.len());
					entry.insert(id);
					reachable.push(dependency);
				}
			}

			cursor += 1;
		}

		let mut targets = Vec::with_capacity(reachable.len());
		for target in &reachable {
			targets.push(resolve_target(target, &ids)?);
		}

		Ok(Hir {
			name,
			root: TargetId(0),
			targets,
		})
	}
}

impl BodyKind {
	fn references(&self) -> Vec<LoweringRef> {
		match self {
			Self::Product(fields) => fields
				.iter()
				.filter_map(|field| match &field.value.0 {
					ValueKind::Target { target, .. } => Some(target.clone()),
					ValueKind::Text { .. } => None,
				})
				.collect(),
			Self::Category(members) => members.clone(),
		}
	}
}

fn pointer_key(target: &Lowering) -> *const LoweringData {
	Rc::as_ptr(&target.0)
}

fn resolve_target(
	target: &Lowering,
	ids: &HashMap<*const LoweringData, TargetId>,
) -> Result<Target, HirError> {
	let body = target.0.body.borrow();
	let body = body.as_ref().ok_or_else(|| HirError::UnboundTarget {
		target: target.name().to_owned(),
	})?;

	let definition = match body {
		BodyKind::Product(fields) => {
			let mut names = HashSet::new();
			let mut resolved = Vec::with_capacity(fields.len());

			for field in fields {
				if field.name.is_empty() {
					return Err(HirError::EmptyFieldName {
						target: target.name().to_owned(),
					});
				}
				if !names.insert(field.name.as_str()) {
					return Err(HirError::DuplicateField {
						target: target.name().to_owned(),
						field: field.name.clone(),
					});
				}

				let (cardinality, value) = match &field.value.0 {
					ValueKind::Target {
						role,
						source_type,
						target: field_target,
						cardinality,
					} => {
						let field_target = field_target.upgrade()?;
						if *source_type != field_target.input_type() {
							return Err(HirError::IncompatibleFieldInput {
								target: target.name().to_owned(),
								field: field.name.clone(),
								role_type: *source_type,
								lowering_type: field_target.input_type(),
							});
						}
						let target_id = ids[&pointer_key(&field_target)];
						(
							*cardinality,
							FieldValue::Target {
								role: role.clone(),
								target: target_id,
							},
						)
					}
					ValueKind::Text { role, cardinality } => {
						(*cardinality, FieldValue::Text { role: role.clone() })
					}
				};

				resolved.push(Field {
					name: field.name.clone(),
					cardinality,
					value,
				});
			}

			TargetDefinition::Product(resolved)
		}
		BodyKind::Category(members) => {
			let mut seen = HashSet::new();
			let mut resolved = Vec::with_capacity(members.len());

			for member in members {
				let member = member.upgrade()?;
				let id = ids[&pointer_key(&member)];
				if !seen.insert(id) {
					return Err(HirError::DuplicateCategoryMember {
						target: target.name().to_owned(),
						member: member.name().to_owned(),
					});
				}
				resolved.push(id);
			}

			TargetDefinition::Category(resolved)
		}
	};

	Ok(Target {
		name: target.name().to_owned(),
		input_type: target.input_type(),
		definition,
	})
}

/// A complete, root-reachable build-time HIR and lowering graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hir {
	name: String,
	root: TargetId,
	targets: Vec<Target>,
}

impl Hir {
	/// The generated HIR language name.
	#[must_use]
	pub fn name(&self) -> &str {
		&self.name
	}

	/// The selected root target.
	#[must_use]
	pub fn root(&self) -> TargetId {
		self.root
	}

	/// Targets in deterministic, root-first discovery order.
	#[must_use]
	pub fn targets(&self) -> &[Target] {
		&self.targets
	}

	/// Looks up a reachable target by its language-defined name.
	#[must_use]
	pub fn target(&self, name: &str) -> Option<(TargetId, &Target)> {
		self
			.targets
			.iter()
			.enumerate()
			.find(|(_, target)| target.name == name)
			.map(|(index, target)| (TargetId(index), target))
	}
}

impl fmt::Display for Hir {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(
			formatter,
			"hir {} root {}",
			self.name, self.targets[self.root.0].name
		)?;
		for target in &self.targets {
			writeln!(
				formatter,
				"target {} <- {}::{}",
				target.name, target.input_type.language, target.input_type.name
			)?;
			match &target.definition {
				TargetDefinition::Product(fields) => {
					for field in fields {
						match &field.value {
							FieldValue::Target { role, target } => writeln!(
								formatter,
								"  {}: {} {} <- {}",
								field.name, field.cardinality, self.targets[target.0].name, role
							)?,
							FieldValue::Text { role } => writeln!(
								formatter,
								"  {}: {} text <- {}",
								field.name, field.cardinality, role
							)?,
						}
					}
				}
				TargetDefinition::Category(members) => {
					write!(formatter, "  category:")?;
					for member in members {
						write!(formatter, " {}", self.targets[member.0].name)?;
					}
					writeln!(formatter)?;
				}
			}
		}
		Ok(())
	}
}

/// Index of a target within [`Hir::targets`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TargetId(pub usize);

/// One resolved, string-named HIR target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
	/// Language-defined output target name.
	pub name: String,
	/// Stable generated input syntax type.
	pub input_type: AstTypeId,
	/// Product fields or ordered category members.
	pub definition: TargetDefinition,
}

/// Resolved shape of a target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetDefinition {
	/// A generated product with ordered fields.
	Product(Vec<Field>),
	/// An ordered generated sum of independently defined targets.
	Category(Vec<TargetId>),
}

/// One resolved product field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
	/// Language-defined output field name.
	pub name: String,
	/// Cardinality inferred from the selected source role.
	pub cardinality: Cardinality,
	/// Source construction and, where applicable, dependent target.
	pub value: FieldValue,
}

/// Resolved construction for a generated field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
	/// Lower nodes selected from `role` through another target.
	Target {
		/// Stable generated source-role name.
		role: String,
		/// Reachable dependent target.
		target: TargetId,
	},
	/// Extract source spelling from a token role.
	Text {
		/// Stable generated source-role name.
		role: String,
	},
}

/// A lowering-plan validation error.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum HirError {
	/// The HIR name was empty.
	#[error("the HIR name cannot be empty")]
	EmptyHirName,
	/// A target name was empty.
	#[error("a lowering target name cannot be empty")]
	EmptyTargetName,
	/// A field name was empty.
	#[error("target `{target}` has an empty field name")]
	EmptyFieldName {
		/// Target containing the field.
		target: String,
	},
	/// A target was referenced before acquiring a definition.
	#[error("lowering target `{target}` has no definition")]
	UnboundTarget {
		/// Referenced target.
		target: String,
	},
	/// The same target acquired a second body.
	#[error("lowering target `{target}` has more than one definition")]
	DuplicateTargetDefinition {
		/// Duplicated target.
		target: String,
	},
	/// The same target name was used with incompatible syntax input types.
	#[error("lowering target `{target}` was defined for both {first:?} and {second:?}")]
	IncompatibleTargetInput {
		/// Conflicting target name.
		target: String,
		/// First input type.
		first: AstTypeId,
		/// Later input type.
		second: AstTypeId,
	},
	/// A product repeated a field name.
	#[error("lowering target `{target}` defines field `{field}` more than once")]
	DuplicateField {
		/// Product target.
		target: String,
		/// Duplicated field.
		field: String,
	},
	/// A selected source role cannot feed the referenced lowering.
	#[error(
		"target `{target}` field `{field}` selects {role_type:?}, but its lowering accepts {lowering_type:?}"
	)]
	IncompatibleFieldInput {
		/// Product target.
		target: String,
		/// Product field.
		field: String,
		/// AST type selected by the role.
		role_type: AstTypeId,
		/// AST type accepted by the target lowering.
		lowering_type: AstTypeId,
	},
	/// A category repeated one member target.
	#[error("lowering category `{target}` includes member `{member}` more than once")]
	DuplicateCategoryMember {
		/// Category target.
		target: String,
		/// Repeated member target.
		member: String,
	},
}

/// An error encountered while turning a resolved [`Hir`] into Rust types.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum HirGenerateError {
	/// A language-defined name cannot produce a Rust identifier.
	#[error("`{name}` cannot be converted to a generated Rust identifier")]
	InvalidRustIdentifier {
		/// Invalid language-defined name.
		name: String,
	},
	/// Two language-defined names normalize to the same Rust identifier.
	#[error("`{first}` and `{second}` both generate the Rust identifier `{identifier}`")]
	RustIdentifierConflict {
		/// First language-defined name.
		first: String,
		/// Conflicting language-defined name.
		second: String,
		/// Colliding generated identifier.
		identifier: String,
	},
	/// The generator produced Rust that could not be parsed.
	#[error("generated HIR source is invalid Rust: {message}")]
	InvalidGeneratedRust {
		/// Parser error from the generated token stream.
		message: String,
	},
	/// Stage 4a requires one category root for each recursive family.
	#[error(
		"recursive family {targets:?} requires exactly one category root, found {category_roots:?}"
	)]
	UnsupportedRecursiveFamily {
		/// Targets participating in the recursive family.
		targets: Vec<String>,
		/// Category targets found in that family.
		category_roots: Vec<String>,
	},
}

/// Typestate builder used by [`LoweringPlan::build`].
pub struct HirBuilder<Name = Missing, Root = Missing> {
	name: Option<String>,
	root: Option<Lowering>,
	_marker: PhantomData<fn() -> (Name, Root)>,
}

impl HirBuilder {
	fn new() -> Self {
		Self {
			name: None,
			root: None,
			_marker: PhantomData,
		}
	}
}

impl<Root> HirBuilder<Missing, Root> {
	/// Sets the generated HIR language name.
	pub fn name(self, name: impl Into<String>) -> HirBuilder<Present, Root> {
		HirBuilder {
			name: Some(name.into()),
			root: self.root,
			_marker: PhantomData,
		}
	}
}

impl<Name> HirBuilder<Name, Missing> {
	/// Selects the root lowering target.
	pub fn root(self, root: Lowering) -> HirBuilder<Name, Present> {
		HirBuilder {
			name: self.name,
			root: Some(root),
			_marker: PhantomData,
		}
	}
}

/// Missing typestate marker for [`HirBuilder`].
#[doc(hidden)]
pub enum Missing {}

/// Present typestate marker for [`HirBuilder`].
#[doc(hidden)]
pub enum Present {}

/// Implemented only by a fully configured [`HirBuilder`].
#[doc(hidden)]
pub trait CompleteHirBuilder {
	fn complete(self) -> (String, Lowering);
}

impl CompleteHirBuilder for HirBuilder<Present, Present> {
	fn complete(self) -> (String, Lowering) {
		(
			self.name.expect("name typestate"),
			self.root.expect("root typestate"),
		)
	}
}
