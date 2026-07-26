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
	AstCastFrom, AstNode, AstRole, AstTypeId, Cardinality, CardinalityMarker, Many, NodeRoleTarget,
	One, Optional, RoleSource, RoleTarget, TokenRoleTarget,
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
		propagate_failure: false,
	}
}

/// Defines a zero-field product.
pub const fn unit() -> Unit {
	Unit
}

/// Defines an ordered category from independently named member targets.
pub fn category(members: impl LoweringMembers) -> Category {
	Category {
		members: members
			.into_members()
			.into_iter()
			.map(|member| member.reference())
			.collect(),
		no_match: PolicySlot::Unspecified,
		failure: PolicySlot::Unspecified,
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
	input_rust_name: &'static str,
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
		<Role::Target as SymbolicRoleTarget<Role::Cardinality>>::select(Role::NAME, Role::RUST_NAME)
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
	fn select(role: &'static str, role_rust_name: &'static str) -> Self::Output;
}

impl<Node, RoleCardinality> SymbolicRoleTarget<RoleCardinality> for NodeRoleTarget<Node>
where
	Node: AstNode,
	RoleCardinality: CardinalityMarker,
{
	type Output = Nodes<Node, RoleCardinality>;

	fn select(role: &'static str, role_rust_name: &'static str) -> Self::Output {
		Nodes {
			role: role.to_owned(),
			role_rust_name,
			_marker: PhantomData,
		}
	}
}

impl<RoleCardinality> SymbolicRoleTarget<RoleCardinality> for TokenRoleTarget
where
	RoleCardinality: CardinalityMarker,
{
	type Output = Tokens<RoleCardinality>;

	fn select(role: &'static str, role_rust_name: &'static str) -> Self::Output {
		Tokens {
			role: role.to_owned(),
			role_rust_name,
			_marker: PhantomData,
		}
	}
}

/// A symbolic selection of AST nodes from a generated source role.
pub struct Nodes<T: AstNode, C: CardinalityMarker> {
	role: String,
	role_rust_name: &'static str,
	_marker: PhantomData<fn() -> (T, C)>,
}

impl<T: AstNode, C: CardinalityMarker> Nodes<T, C> {
	/// Lowers every selected node through `target`.
	#[must_use]
	pub fn lower_with(self, target: Lowering) -> Value {
		Value(ValueKind::Target {
			role: self.role,
			role_rust_name: self.role_rust_name,
			source_type: T::AST_TYPE,
			target: target.reference(),
			cardinality: C::CARDINALITY,
		})
	}
}

impl<T: AstNode> Nodes<T, Many> {
	/// Structurally matches this complete repeated role and builds a target body
	/// from its typed symbolic captures.
	pub fn match_sequence<Pattern, Body>(
		self,
		pattern: Pattern,
		build: impl FnOnce(Pattern::Captures) -> Body,
	) -> Recognized<Body>
	where
		Pattern: SequencePattern<NodeSequenceItems<T>>,
		Body: IntoLoweringBody,
	{
		let scope = Rc::new(());
		let (elements, captures) = pattern.into_sequence(Rc::clone(&scope));
		Recognized {
			recognition: RecognitionExpression {
				scope,
				role: self.role,
				role_rust_name: self.role_rust_name,
				item: SequenceItemExpression::Node {
					source_type: T::AST_TYPE,
					source_rust_name: T::RUST_NAME,
				},
				elements,
			},
			body: build(captures),
		}
	}
}

/// A symbolic selection of source tokens from a generated source role.
pub struct Tokens<C: CardinalityMarker> {
	role: String,
	role_rust_name: &'static str,
	_marker: PhantomData<fn() -> C>,
}

impl<C: CardinalityMarker> Tokens<C> {
	/// Extracts source spelling as a generated HIR text field.
	#[must_use]
	pub fn text(self) -> Value {
		Value(ValueKind::Text {
			role: self.role,
			role_rust_name: self.role_rust_name,
			cardinality: C::CARDINALITY,
		})
	}
}

impl Tokens<Many> {
	/// Structurally matches this complete repeated token role and builds a
	/// target body from its typed symbolic captures.
	pub fn match_sequence<Pattern, Body>(
		self,
		pattern: Pattern,
		build: impl FnOnce(Pattern::Captures) -> Body,
	) -> Recognized<Body>
	where
		Pattern: SequencePattern<TokenSequenceItems>,
		Body: IntoLoweringBody,
	{
		let scope = Rc::new(());
		let (elements, captures) = pattern.into_sequence(Rc::clone(&scope));
		Recognized {
			recognition: RecognitionExpression {
				scope,
				role: self.role,
				role_rust_name: self.role_rust_name,
				item: SequenceItemExpression::Token,
				elements,
			},
			body: build(captures),
		}
	}
}

/// Matches one sequence item by its sole significant token spelling.
pub fn exact(spelling: impl Into<String>) -> Exact {
	Exact {
		spelling: spelling.into(),
	}
}

/// Captures one sequence node narrowed to `T`.
pub const fn capture<T: AstNode>() -> Capture<T> {
	Capture {
		_marker: PhantomData,
	}
}

/// Captures the remainder of a node sequence, narrowing every item to `T`.
pub const fn capture_many<T: AstNode>() -> CaptureMany<T> {
	CaptureMany {
		_marker: PhantomData,
	}
}

/// Captures one token from a repeated token role.
pub const fn capture_token() -> CaptureToken {
	CaptureToken
}

/// Captures the remainder of a repeated token role.
pub const fn capture_tokens() -> CaptureTokens {
	CaptureTokens
}

/// A non-capturing exact-spelling sequence element.
#[must_use]
pub struct Exact {
	spelling: String,
}

impl Exact {
	/// Commits the target after this exact element matches.
	pub fn commit(self) -> Committed<Self> {
		Committed(self)
	}
}

/// A typed singular node capture.
#[must_use]
pub struct Capture<T: AstNode> {
	_marker: PhantomData<fn() -> T>,
}

impl<T: AstNode> Capture<T> {
	/// Commits the target after this typed capture matches.
	pub const fn commit(self) -> Committed<Self> {
		Committed(self)
	}
}

/// A typed capture of the remaining sequence nodes.
#[must_use]
pub struct CaptureMany<T: AstNode> {
	_marker: PhantomData<fn() -> T>,
}

impl<T: AstNode> CaptureMany<T> {
	/// Commits the target after this remaining-node capture matches.
	pub const fn commit(self) -> Committed<Self> {
		Committed(self)
	}
}

/// A singular token capture pattern.
#[must_use]
pub struct CaptureToken;

impl CaptureToken {
	/// Commits the target after this token capture matches.
	pub const fn commit(self) -> Committed<Self> {
		Committed(self)
	}
}

/// A capture of all remaining tokens.
#[must_use]
pub struct CaptureTokens;

impl CaptureTokens {
	/// Commits the target after this remaining-token capture matches.
	pub const fn commit(self) -> Committed<Self> {
		Committed(self)
	}
}

/// A sequence element whose successful match commits the target.
#[must_use]
pub struct Committed<Pattern>(Pattern);

/// A typed symbolic node capture passed to a match callback.
pub struct CapturedNodes<T: AstNode, C: CardinalityMarker> {
	scope: Rc<()>,
	capture: u32,
	_marker: PhantomData<fn() -> (T, C)>,
}

impl<T: AstNode, C: CardinalityMarker> CapturedNodes<T, C> {
	/// Lowers every captured node through `target`.
	#[must_use]
	pub fn lower_with(self, target: Lowering) -> Value {
		Value(ValueKind::CapturedTarget {
			scope: self.scope,
			capture: self.capture,
			source_type: T::AST_TYPE,
			target: target.reference(),
			cardinality: C::CARDINALITY,
		})
	}
}

/// A typed symbolic token capture passed to a match callback.
pub struct CapturedTokens<C: CardinalityMarker> {
	scope: Rc<()>,
	capture: u32,
	_marker: PhantomData<fn() -> C>,
}

impl<C: CardinalityMarker> CapturedTokens<C> {
	/// Extracts captured source spelling as generated HIR text.
	#[must_use]
	pub fn text(self) -> Value {
		Value(ValueKind::CapturedText {
			scope: self.scope,
			capture: self.capture,
			cardinality: C::CARDINALITY,
		})
	}
}

/// Node-sequence item marker used by the typed pattern protocol.
#[doc(hidden)]
pub struct NodeSequenceItems<T: AstNode>(PhantomData<fn() -> T>);

/// Token-sequence item marker used by the typed pattern protocol.
#[doc(hidden)]
pub struct TokenSequenceItems;

/// Converts a tuple of structural pattern elements into a resolved sequence
/// plus only its explicit typed captures.
#[doc(hidden)]
#[allow(private_bounds)]
pub trait SequencePattern<Item>: pattern_sealed::Pattern<Item> {
	/// Flat tuple passed to the plan-building callback.
	type Captures;

	/// Resolves the authored pattern and constructs symbolic captures.
	fn into_sequence(self, scope: Rc<()>) -> (Vec<PatternElementExpression>, Self::Captures);
}

mod pattern_sealed {
	pub trait Element<Item> {}
	pub trait Pattern<Item> {}
}

#[doc(hidden)]
#[allow(private_bounds)]
pub trait SequenceElement<Item>: pattern_sealed::Element<Item> {
	type Captures: CaptureList;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures);
}

impl<Item> pattern_sealed::Element<Item> for Exact {}

impl<Item> SequenceElement<Item> for Exact {
	type Captures = CaptureNil;

	fn into_element(
		self,
		_scope: &Rc<()>,
		_next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		(
			PatternElementExpression::Exact {
				spelling: self.spelling,
				commit: false,
			},
			CaptureNil,
		)
	}
}

impl<Source, Target> pattern_sealed::Element<NodeSequenceItems<Source>> for Capture<Target>
where
	Source: AstNode,
	Target: AstCastFrom<Source>,
{
}

impl<Source, Target> SequenceElement<NodeSequenceItems<Source>> for Capture<Target>
where
	Source: AstNode,
	Target: AstCastFrom<Source>,
{
	type Captures = CaptureCons<CapturedNodes<Target, One>, CaptureNil>;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		let capture = allocate_capture(next_capture);
		(
			PatternElementExpression::NodeCapture {
				capture,
				source_type: Target::AST_TYPE,
				source_rust_name: Target::RUST_NAME,
				cardinality: Cardinality::One,
				commit: false,
			},
			CaptureCons(
				CapturedNodes {
					scope: Rc::clone(scope),
					capture,
					_marker: PhantomData,
				},
				CaptureNil,
			),
		)
	}
}

impl<Source, Target> pattern_sealed::Element<NodeSequenceItems<Source>> for CaptureMany<Target>
where
	Source: AstNode,
	Target: AstCastFrom<Source>,
{
}

impl<Source, Target> SequenceElement<NodeSequenceItems<Source>> for CaptureMany<Target>
where
	Source: AstNode,
	Target: AstCastFrom<Source>,
{
	type Captures = CaptureCons<CapturedNodes<Target, Many>, CaptureNil>;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		let capture = allocate_capture(next_capture);
		(
			PatternElementExpression::NodeCapture {
				capture,
				source_type: Target::AST_TYPE,
				source_rust_name: Target::RUST_NAME,
				cardinality: Cardinality::Many,
				commit: false,
			},
			CaptureCons(
				CapturedNodes {
					scope: Rc::clone(scope),
					capture,
					_marker: PhantomData,
				},
				CaptureNil,
			),
		)
	}
}

impl pattern_sealed::Element<TokenSequenceItems> for CaptureToken {}

impl SequenceElement<TokenSequenceItems> for CaptureToken {
	type Captures = CaptureCons<CapturedTokens<One>, CaptureNil>;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		let capture = allocate_capture(next_capture);
		(
			PatternElementExpression::TokenCapture {
				capture,
				cardinality: Cardinality::One,
				commit: false,
			},
			CaptureCons(
				CapturedTokens {
					scope: Rc::clone(scope),
					capture,
					_marker: PhantomData,
				},
				CaptureNil,
			),
		)
	}
}

impl pattern_sealed::Element<TokenSequenceItems> for CaptureTokens {}

impl SequenceElement<TokenSequenceItems> for CaptureTokens {
	type Captures = CaptureCons<CapturedTokens<Many>, CaptureNil>;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		let capture = allocate_capture(next_capture);
		(
			PatternElementExpression::TokenCapture {
				capture,
				cardinality: Cardinality::Many,
				commit: false,
			},
			CaptureCons(
				CapturedTokens {
					scope: Rc::clone(scope),
					capture,
					_marker: PhantomData,
				},
				CaptureNil,
			),
		)
	}
}

impl<Item, Pattern> pattern_sealed::Element<Item> for Committed<Pattern> where
	Pattern: SequenceElement<Item>
{
}

impl<Item, Pattern> SequenceElement<Item> for Committed<Pattern>
where
	Pattern: SequenceElement<Item>,
{
	type Captures = Pattern::Captures;

	fn into_element(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
	) -> (PatternElementExpression, Self::Captures) {
		let (mut element, captures) = self.0.into_element(scope, next_capture);
		element.set_commit();
		(element, captures)
	}
}

fn allocate_capture(next_capture: &mut u32) -> u32 {
	let capture = *next_capture;
	*next_capture = next_capture
		.checked_add(1)
		.expect("a lowering pattern cannot contain more than u32::MAX captures");
	capture
}

#[doc(hidden)]
pub trait CaptureList {}

#[doc(hidden)]
pub struct CaptureNil;
#[doc(hidden)]
pub struct CaptureCons<Head, Tail>(pub Head, pub Tail);

impl CaptureList for CaptureNil {}
impl<Head, Tail: CaptureList> CaptureList for CaptureCons<Head, Tail> {}

#[doc(hidden)]
pub trait ConcatCaptures<Tail: CaptureList>: CaptureList {
	type Output: CaptureList;

	fn concat(self, tail: Tail) -> Self::Output;
}

impl<Tail: CaptureList> ConcatCaptures<Tail> for CaptureNil {
	type Output = Tail;

	fn concat(self, tail: Tail) -> Self::Output {
		tail
	}
}

impl<Head, Rest, Tail> ConcatCaptures<Tail> for CaptureCons<Head, Rest>
where
	Rest: ConcatCaptures<Tail>,
	Tail: CaptureList,
{
	type Output = CaptureCons<Head, Rest::Output>;

	fn concat(self, tail: Tail) -> Self::Output {
		CaptureCons(self.0, self.1.concat(tail))
	}
}

#[doc(hidden)]
pub struct PatternNil;
#[doc(hidden)]
pub struct PatternCons<Head, Tail>(pub Head, pub Tail);

#[doc(hidden)]
pub trait BuildPattern<Item> {
	type Captures: CaptureList;

	fn build(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
		elements: &mut Vec<PatternElementExpression>,
	) -> Self::Captures;
}

impl<Item> BuildPattern<Item> for PatternNil {
	type Captures = CaptureNil;

	fn build(
		self,
		_scope: &Rc<()>,
		_next_capture: &mut u32,
		_elements: &mut Vec<PatternElementExpression>,
	) -> Self::Captures {
		CaptureNil
	}
}

impl<Item, Head, Tail> BuildPattern<Item> for PatternCons<Head, Tail>
where
	Head: SequenceElement<Item>,
	Tail: BuildPattern<Item>,
	Head::Captures: ConcatCaptures<Tail::Captures>,
{
	type Captures = <Head::Captures as ConcatCaptures<Tail::Captures>>::Output;

	fn build(
		self,
		scope: &Rc<()>,
		next_capture: &mut u32,
		elements: &mut Vec<PatternElementExpression>,
	) -> Self::Captures {
		let (element, head) = self.0.into_element(scope, next_capture);
		elements.push(element);
		let tail = self.1.build(scope, next_capture, elements);
		head.concat(tail)
	}
}

#[doc(hidden)]
pub trait IntoCaptureTuple {
	type Tuple;

	fn into_tuple(self) -> Self::Tuple;
}

impl IntoCaptureTuple for CaptureNil {
	type Tuple = ();

	fn into_tuple(self) -> Self::Tuple {}
}

macro_rules! impl_capture_tuple {
	($($capture:ident),+) => {
		impl<$($capture),+> IntoCaptureTuple for capture_list_type!($($capture),+) {
			type Tuple = ($($capture,)+);

			#[allow(non_snake_case)]
			fn into_tuple(self) -> Self::Tuple {
				let capture_list_pattern!($($capture),+) = self;
				($($capture,)+)
			}
		}
	};
}

macro_rules! capture_list_type {
	($head:ident) => {
		CaptureCons<$head, CaptureNil>
	};
	($head:ident, $($tail:ident),+) => {
		CaptureCons<$head, capture_list_type!($($tail),+)>
	};
}

macro_rules! capture_list_pattern {
	($head:ident) => {
		CaptureCons($head, CaptureNil)
	};
	($head:ident, $($tail:ident),+) => {
		CaptureCons($head, capture_list_pattern!($($tail),+))
	};
}

impl_capture_tuple!(A);
impl_capture_tuple!(A, B);
impl_capture_tuple!(A, B, C);
impl_capture_tuple!(A, B, C, D);
impl_capture_tuple!(A, B, C, D, E);
impl_capture_tuple!(A, B, C, D, E, F);
impl_capture_tuple!(A, B, C, D, E, F, G);
impl_capture_tuple!(A, B, C, D, E, F, G, H);

macro_rules! pattern_list_type {
	($head:ident) => {
		PatternCons<$head, PatternNil>
	};
	($head:ident, $($tail:ident),+) => {
		PatternCons<$head, pattern_list_type!($($tail),+)>
	};
}

macro_rules! pattern_list_value {
	($head:ident) => {
		PatternCons($head, PatternNil)
	};
	($head:ident, $($tail:ident),+) => {
		PatternCons($head, pattern_list_value!($($tail),+))
	};
}

macro_rules! impl_sequence_pattern {
	($($pattern:ident),+) => {
		impl<Item, $($pattern),+> pattern_sealed::Pattern<Item> for ($($pattern,)+)
		where
			pattern_list_type!($($pattern),+): BuildPattern<Item>,
			<pattern_list_type!($($pattern),+) as BuildPattern<Item>>::Captures:
				IntoCaptureTuple,
		{
		}

		impl<Item, $($pattern),+> SequencePattern<Item> for ($($pattern,)+)
		where
			pattern_list_type!($($pattern),+): BuildPattern<Item>,
			<pattern_list_type!($($pattern),+) as BuildPattern<Item>>::Captures:
				IntoCaptureTuple,
		{
			type Captures =
				<<pattern_list_type!($($pattern),+) as BuildPattern<Item>>::Captures
					as IntoCaptureTuple>::Tuple;

			#[allow(non_snake_case)]
			fn into_sequence(
				self,
				scope: Rc<()>,
			) -> (Vec<PatternElementExpression>, Self::Captures) {
				let ($($pattern,)+) = self;
				let patterns = pattern_list_value!($($pattern),+);
				let mut next_capture = 0;
				let mut elements = Vec::new();
				let captures = patterns
					.build(&scope, &mut next_capture, &mut elements)
					.into_tuple();
				(elements, captures)
			}
		}
	};
}

impl_sequence_pattern!(A);
impl_sequence_pattern!(A, B);
impl_sequence_pattern!(A, B, C);
impl_sequence_pattern!(A, B, C, D);
impl_sequence_pattern!(A, B, C, D, E);
impl_sequence_pattern!(A, B, C, D, E, F);
impl_sequence_pattern!(A, B, C, D, E, F, G);
impl_sequence_pattern!(A, B, C, D, E, F, G, H);

/// A target body guarded by structural source recognition.
#[must_use]
pub struct Recognized<Body> {
	recognition: RecognitionExpression,
	body: Body,
}

struct RecognitionExpression {
	scope: Rc<()>,
	role: String,
	role_rust_name: &'static str,
	item: SequenceItemExpression,
	elements: Vec<PatternElementExpression>,
}

enum SequenceItemExpression {
	Node {
		source_type: AstTypeId,
		source_rust_name: &'static str,
	},
	Token,
}

#[doc(hidden)]
pub enum PatternElementExpression {
	Exact {
		spelling: String,
		commit: bool,
	},
	NodeCapture {
		capture: u32,
		source_type: AstTypeId,
		source_rust_name: &'static str,
		cardinality: Cardinality,
		commit: bool,
	},
	TokenCapture {
		capture: u32,
		cardinality: Cardinality,
		commit: bool,
	},
}

impl PatternElementExpression {
	fn set_commit(&mut self) {
		match self {
			Self::Exact { commit, .. }
			| Self::NodeCapture { commit, .. }
			| Self::TokenCapture { commit, .. } => *commit = true,
		}
	}
}

/// An opaque field construction produced by a typed source selection.
pub struct Value(ValueKind);

enum ValueKind {
	Target {
		role: String,
		role_rust_name: &'static str,
		source_type: AstTypeId,
		target: LoweringRef,
		cardinality: Cardinality,
	},
	Text {
		role: String,
		role_rust_name: &'static str,
		cardinality: Cardinality,
	},
	CapturedTarget {
		scope: Rc<()>,
		capture: u32,
		source_type: AstTypeId,
		target: LoweringRef,
		cardinality: Cardinality,
	},
	CapturedText {
		scope: Rc<()>,
		capture: u32,
		cardinality: Cardinality,
	},
}

/// An accumulated product definition.
#[must_use]
pub struct Fields {
	fields: Vec<FieldExpression>,
	propagate_failure: bool,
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

	/// Declares that committed construction failures escape to the enclosing
	/// category recovery policy.
	pub fn propagate_failure(mut self) -> Self {
		self.propagate_failure = true;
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
	no_match: PolicySlot<NoMatchExpression>,
	failure: PolicySlot<FailureExpression>,
}

impl Category {
	/// Uses `target` only after every ordinary member returns `NoMatch`.
	pub fn otherwise(mut self, target: Lowering) -> Self {
		self
			.no_match
			.set(NoMatchExpression::Otherwise(target.reference()));
		self
	}

	/// Declares that `NoMatch` escapes to the enclosing category.
	pub fn propagate_no_match(mut self) -> Self {
		self.no_match.set(NoMatchExpression::Propagate);
		self
	}

	/// Uses `target` after committed construction fails.
	pub fn recover_with(mut self, target: Lowering) -> Self {
		self
			.failure
			.set(FailureExpression::RecoverWith(target.reference()));
		self
	}

	/// Declares that committed construction failure escapes to the enclosing
	/// category.
	pub fn propagate_failure(mut self) -> Self {
		self.failure.set(FailureExpression::Propagate);
		self
	}
}

enum PolicySlot<T> {
	Unspecified,
	Set(T),
	Duplicate,
}

impl<T> PolicySlot<T> {
	fn set(&mut self, value: T) {
		*self = match self {
			Self::Unspecified => Self::Set(value),
			Self::Set(_) | Self::Duplicate => Self::Duplicate,
		};
	}
}

enum NoMatchExpression {
	Propagate,
	Otherwise(LoweringRef),
}

enum FailureExpression {
	Propagate,
	RecoverWith(LoweringRef),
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
		LoweringBody(BodyKind::Product {
			fields: self.fields,
			propagate_failure: self.propagate_failure,
		})
	}
}

impl IntoLoweringBody for Category {
	fn into_lowering_body(self) -> LoweringBody {
		LoweringBody(BodyKind::Category {
			members: self.members,
			no_match: self.no_match,
			failure: self.failure,
		})
	}
}

/// A zero-field product body returned by [`unit`].
#[must_use]
pub struct Unit;

impl IntoLoweringBody for Unit {
	fn into_lowering_body(self) -> LoweringBody {
		LoweringBody(BodyKind::Unit)
	}
}

impl<Body> IntoLoweringBody for Recognized<Body>
where
	Body: IntoLoweringBody,
{
	fn into_lowering_body(self) -> LoweringBody {
		LoweringBody(BodyKind::Recognized {
			recognition: self.recognition,
			body: Box::new(self.body.into_lowering_body().0),
		})
	}
}

mod private {
	pub trait Sealed {}

	impl Sealed for super::Fields {}
	impl Sealed for super::Category {}
	impl Sealed for super::Unit {}
	impl<Body: super::IntoLoweringBody> Sealed for super::Recognized<Body> {}
}

/// Opaque lowering body used by the sealed [`IntoLoweringBody`] protocol.
#[doc(hidden)]
pub struct LoweringBody(BodyKind);

enum BodyKind {
	Unit,
	Product {
		fields: Vec<FieldExpression>,
		propagate_failure: bool,
	},
	Category {
		members: Vec<LoweringRef>,
		no_match: PolicySlot<NoMatchExpression>,
		failure: PolicySlot<FailureExpression>,
	},
	Recognized {
		recognition: RecognitionExpression,
		body: Box<BodyKind>,
	},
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
			input_rust_name: T::RUST_NAME,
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

		validate_policy_cycles(&targets)?;
		let outcomes = analyze_outcomes(&targets);
		validate_outcome_policies(&targets, &outcomes)?;
		let root_outcomes = outcomes[0];
		if !root_outcomes.is_total() {
			return Err(HirError::NonTotalRoot {
				target: targets[0].name.clone(),
				may_no_match: root_outcomes.may_no_match,
				may_fail: root_outcomes.may_fail,
			});
		}

		Ok(Hir {
			name,
			root: TargetId(0),
			targets,
			outcomes,
		})
	}
}

impl BodyKind {
	fn references(&self) -> Vec<LoweringRef> {
		match self {
			Self::Unit => Vec::new(),
			Self::Product { fields, .. } => fields
				.iter()
				.filter_map(|field| match &field.value.0 {
					ValueKind::Target { target, .. } | ValueKind::CapturedTarget { target, .. } => {
						Some(target.clone())
					}
					ValueKind::Text { .. } | ValueKind::CapturedText { .. } => None,
				})
				.collect(),
			Self::Category {
				members,
				no_match,
				failure,
			} => {
				let mut references = members.clone();
				if let PolicySlot::Set(NoMatchExpression::Otherwise(target)) = no_match {
					references.push(target.clone());
				}
				if let PolicySlot::Set(FailureExpression::RecoverWith(target)) = failure {
					references.push(target.clone());
				}
				references
			}
			Self::Recognized { body, .. } => body.references(),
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

	let (recognition_expression, body) = match body {
		BodyKind::Recognized { recognition, body } => (Some(recognition), body.as_ref()),
		_ => (None, body),
	};
	let recognition = recognition_expression
		.map(|expression| resolve_recognition(target, expression))
		.transpose()?;

	let definition = match body {
		BodyKind::Unit => TargetDefinition::Unit,
		BodyKind::Product {
			fields,
			propagate_failure,
		} => {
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
						role_rust_name,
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
								role_rust_name: (*role_rust_name).to_owned(),
								target: target_id,
							},
						)
					}
					ValueKind::Text {
						role,
						role_rust_name,
						cardinality,
					} => (
						*cardinality,
						FieldValue::Text {
							role: role.clone(),
							role_rust_name: (*role_rust_name).to_owned(),
						},
					),
					ValueKind::CapturedTarget {
						scope,
						capture,
						source_type,
						target: field_target,
						cardinality,
					} => {
						let recognition =
							recognition
								.as_ref()
								.ok_or_else(|| HirError::CaptureOutsideRecognition {
									target: target.name().to_owned(),
									field: field.name.clone(),
									capture: *capture,
								})?;
						let recognition_expression =
							recognition_expression.expect("resolved recognition has an expression");
						CaptureValidation {
							target,
							field: &field.name,
							recognition,
							expected_scope: &recognition_expression.scope,
						}
						.node(scope, *capture, *source_type, *cardinality)?;
						let field_target = field_target.upgrade()?;
						if *source_type != field_target.input_type() {
							return Err(HirError::IncompatibleFieldInput {
								target: target.name().to_owned(),
								field: field.name.clone(),
								role_type: *source_type,
								lowering_type: field_target.input_type(),
							});
						}
						(
							*cardinality,
							FieldValue::CapturedTarget {
								capture: *capture,
								target: ids[&pointer_key(&field_target)],
							},
						)
					}
					ValueKind::CapturedText {
						scope,
						capture,
						cardinality,
					} => {
						let recognition =
							recognition
								.as_ref()
								.ok_or_else(|| HirError::CaptureOutsideRecognition {
									target: target.name().to_owned(),
									field: field.name.clone(),
									capture: *capture,
								})?;
						let recognition_expression =
							recognition_expression.expect("resolved recognition has an expression");
						CaptureValidation {
							target,
							field: &field.name,
							recognition,
							expected_scope: &recognition_expression.scope,
						}
						.token(scope, *capture, *cardinality)?;
						(*cardinality, FieldValue::CapturedText { capture: *capture })
					}
				};

				resolved.push(Field {
					name: field.name.clone(),
					cardinality,
					value,
				});
			}

			TargetDefinition::Product(Product {
				fields: resolved,
				propagate_failure: *propagate_failure,
			})
		}
		BodyKind::Category {
			members,
			no_match,
			failure,
		} => {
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

			let no_match = resolve_no_match_policy(target, no_match, ids)?;
			let failure = resolve_failure_policy(target, failure, ids)?;
			TargetDefinition::Category(CategoryDefinition {
				members: resolved,
				no_match,
				failure,
			})
		}
		BodyKind::Recognized { .. } => {
			return Err(HirError::NestedRecognition {
				target: target.name().to_owned(),
			});
		}
	};

	Ok(Target {
		name: target.name().to_owned(),
		input_type: target.input_type(),
		input_rust_name: target.0.input_rust_name.to_owned(),
		recognition,
		definition,
	})
}

fn resolve_recognition(
	target: &Lowering,
	expression: &RecognitionExpression,
) -> Result<Recognition, HirError> {
	let item = match expression.item {
		SequenceItemExpression::Node {
			source_type,
			source_rust_name,
		} => SequenceItem::Node {
			source_type,
			source_rust_name: source_rust_name.to_owned(),
		},
		SequenceItemExpression::Token => SequenceItem::Token,
	};
	let mut elements = Vec::with_capacity(expression.elements.len());
	for (index, element) in expression.elements.iter().enumerate() {
		let resolved = match element {
			PatternElementExpression::Exact { spelling, commit } => PatternElement::Exact {
				spelling: spelling.clone(),
				commit: *commit,
			},
			PatternElementExpression::NodeCapture {
				capture,
				source_type,
				source_rust_name,
				cardinality,
				commit,
			} => {
				if *cardinality == Cardinality::Many && index + 1 != expression.elements.len() {
					return Err(HirError::NonTerminalManyCapture {
						target: target.name().to_owned(),
						pattern_index: u32::try_from(index)
							.expect("pattern length was already bounded by u32 capture IDs"),
					});
				}
				PatternElement::NodeCapture {
					capture: *capture,
					source_type: *source_type,
					source_rust_name: (*source_rust_name).to_owned(),
					cardinality: *cardinality,
					commit: *commit,
				}
			}
			PatternElementExpression::TokenCapture {
				capture,
				cardinality,
				commit,
			} => {
				if *cardinality == Cardinality::Many && index + 1 != expression.elements.len() {
					return Err(HirError::NonTerminalManyCapture {
						target: target.name().to_owned(),
						pattern_index: u32::try_from(index)
							.expect("pattern length was already bounded by u32 capture IDs"),
					});
				}
				PatternElement::TokenCapture {
					capture: *capture,
					cardinality: *cardinality,
					commit: *commit,
				}
			}
		};
		elements.push(resolved);
	}

	Ok(Recognition {
		role: expression.role.clone(),
		role_rust_name: expression.role_rust_name.to_owned(),
		item,
		elements,
	})
}

struct CaptureValidation<'a> {
	target: &'a Lowering,
	field: &'a str,
	recognition: &'a Recognition,
	expected_scope: &'a Rc<()>,
}

impl CaptureValidation<'_> {
	fn node(
		&self,
		scope: &Rc<()>,
		capture: u32,
		source_type: AstTypeId,
		cardinality: Cardinality,
	) -> Result<(), HirError> {
		let element = self.element(scope, capture)?;
		if matches!(
			element,
			PatternElement::NodeCapture {
				source_type: captured_type,
				cardinality: captured_cardinality,
				..
			} if *captured_type == source_type && *captured_cardinality == cardinality
		) {
			Ok(())
		} else {
			Err(self.incompatible(capture))
		}
	}

	fn token(&self, scope: &Rc<()>, capture: u32, cardinality: Cardinality) -> Result<(), HirError> {
		let element = self.element(scope, capture)?;
		if matches!(
			element,
			PatternElement::TokenCapture {
				cardinality: captured_cardinality,
				..
			} if *captured_cardinality == cardinality
		) {
			Ok(())
		} else {
			Err(self.incompatible(capture))
		}
	}

	fn element(&self, scope: &Rc<()>, capture: u32) -> Result<&PatternElement, HirError> {
		self
			.recognition
			.capture(capture)
			.filter(|_| Rc::ptr_eq(self.expected_scope, scope))
			.ok_or_else(|| HirError::UnknownCapture {
				target: self.target.name().to_owned(),
				field: self.field.to_owned(),
				capture,
			})
	}

	fn incompatible(&self, capture: u32) -> HirError {
		HirError::IncompatibleCapture {
			target: self.target.name().to_owned(),
			field: self.field.to_owned(),
			capture,
		}
	}
}

fn resolve_no_match_policy(
	target: &Lowering,
	policy: &PolicySlot<NoMatchExpression>,
	ids: &HashMap<*const LoweringData, TargetId>,
) -> Result<NoMatchPolicy, HirError> {
	match policy {
		PolicySlot::Unspecified => Ok(NoMatchPolicy::Unspecified),
		PolicySlot::Duplicate => Err(HirError::DuplicateOutcomePolicy {
			target: target.name().to_owned(),
			outcome: Outcome::NoMatch,
		}),
		PolicySlot::Set(NoMatchExpression::Propagate) => Ok(NoMatchPolicy::Propagate),
		PolicySlot::Set(NoMatchExpression::Otherwise(fallback)) => Ok(NoMatchPolicy::Otherwise(
			resolve_policy_target(target, fallback, Outcome::NoMatch, ids)?,
		)),
	}
}

fn resolve_failure_policy(
	target: &Lowering,
	policy: &PolicySlot<FailureExpression>,
	ids: &HashMap<*const LoweringData, TargetId>,
) -> Result<FailurePolicy, HirError> {
	match policy {
		PolicySlot::Unspecified => Ok(FailurePolicy::Unspecified),
		PolicySlot::Duplicate => Err(HirError::DuplicateOutcomePolicy {
			target: target.name().to_owned(),
			outcome: Outcome::Failed,
		}),
		PolicySlot::Set(FailureExpression::Propagate) => Ok(FailurePolicy::Propagate),
		PolicySlot::Set(FailureExpression::RecoverWith(recovery)) => Ok(FailurePolicy::RecoverWith(
			resolve_policy_target(target, recovery, Outcome::Failed, ids)?,
		)),
	}
}

fn resolve_policy_target(
	target: &Lowering,
	policy_target: &LoweringRef,
	outcome: Outcome,
	ids: &HashMap<*const LoweringData, TargetId>,
) -> Result<TargetId, HirError> {
	let policy_target = policy_target.upgrade()?;
	if target.input_type() != policy_target.input_type() {
		return Err(HirError::IncompatiblePolicyInput {
			target: target.name().to_owned(),
			outcome,
			policy_target: policy_target.name().to_owned(),
			expected: target.input_type(),
			actual: policy_target.input_type(),
		});
	}
	Ok(ids[&pointer_key(&policy_target)])
}

fn analyze_outcomes(targets: &[Target]) -> Vec<OutcomeSummary> {
	let mut outcomes = vec![OutcomeSummary::default(); targets.len()];
	loop {
		let mut changed = false;
		for (index, target) in targets.iter().enumerate() {
			let mut next = match &target.definition {
				TargetDefinition::Unit => OutcomeSummary::default(),
				TargetDefinition::Product(product) => OutcomeSummary {
					may_no_match: false,
					may_fail: product_may_fail(product, &outcomes),
				},
				TargetDefinition::Category(category) => {
					category_outcomes(target, category, targets, &outcomes)
				}
			};
			if let Some(recognition) = &target.recognition {
				next.may_no_match |= recognition_may_no_match(recognition);
				next.may_fail |= recognition_may_fail(recognition);
			}
			if outcomes[index] != next {
				outcomes[index] = next;
				changed = true;
			}
		}
		if !changed {
			return outcomes;
		}
	}
}

fn product_may_fail(product: &Product, outcomes: &[OutcomeSummary]) -> bool {
	product.fields.iter().any(|field| match field.value {
		FieldValue::Target { target, .. } => {
			let target = outcomes[target.0];
			field.cardinality == Cardinality::One || target.may_no_match || target.may_fail
		}
		FieldValue::Text { .. } => field.cardinality == Cardinality::One,
		FieldValue::CapturedTarget { target, .. } => {
			let target = outcomes[target.0];
			target.may_no_match || target.may_fail
		}
		FieldValue::CapturedText { .. } => false,
	})
}

fn recognition_may_no_match(recognition: &Recognition) -> bool {
	let mut committed = false;
	for element in &recognition.elements {
		if !committed && recognition_element_may_mismatch(recognition, element) {
			return true;
		}
		committed |= element.commit();
	}
	!committed && !recognition_consumes_suffix(recognition)
}

fn recognition_may_fail(recognition: &Recognition) -> bool {
	let mut committed = false;
	for element in &recognition.elements {
		if committed && recognition_element_may_mismatch(recognition, element) {
			return true;
		}
		committed |= element.commit();
	}
	committed && !recognition_consumes_suffix(recognition)
}

fn recognition_element_may_mismatch(recognition: &Recognition, element: &PatternElement) -> bool {
	match element {
		PatternElement::Exact { .. }
		| PatternElement::NodeCapture {
			cardinality: Cardinality::One,
			..
		}
		| PatternElement::TokenCapture {
			cardinality: Cardinality::One,
			..
		} => true,
		PatternElement::NodeCapture {
			source_type,
			cardinality: Cardinality::Many,
			..
		} => !matches!(
			recognition.item,
			SequenceItem::Node {
				source_type: item_type,
				..
			} if item_type == *source_type
		),
		PatternElement::TokenCapture {
			cardinality: Cardinality::Many,
			..
		} => false,
		PatternElement::NodeCapture {
			cardinality: Cardinality::Optional,
			..
		}
		| PatternElement::TokenCapture {
			cardinality: Cardinality::Optional,
			..
		} => unreachable!("recognition captures are never optional"),
	}
}

fn recognition_consumes_suffix(recognition: &Recognition) -> bool {
	matches!(
		recognition.elements.last(),
		Some(
			PatternElement::NodeCapture {
				cardinality: Cardinality::Many,
				..
			} | PatternElement::TokenCapture {
				cardinality: Cardinality::Many,
				..
			}
		)
	)
}

fn category_outcomes(
	target: &Target,
	category: &CategoryDefinition,
	targets: &[Target],
	outcomes: &[OutcomeSummary],
) -> OutcomeSummary {
	let ordinary_may_no_match = category.members.iter().all(|member| {
		targets[member.0].input_type != target.input_type || outcomes[member.0].may_no_match
	});
	let (may_no_match, fallback_may_fail) = if ordinary_may_no_match {
		match category.no_match {
			NoMatchPolicy::Unspecified | NoMatchPolicy::Propagate => (true, false),
			NoMatchPolicy::Otherwise(target) => {
				let fallback = outcomes[target.0];
				(fallback.may_no_match, fallback.may_fail)
			}
		}
	} else {
		(false, false)
	};
	let committed_may_fail = fallback_may_fail
		|| category
			.members
			.iter()
			.any(|member| outcomes[member.0].may_fail);
	let may_fail = if committed_may_fail {
		match category.failure {
			FailurePolicy::Unspecified | FailurePolicy::Propagate => true,
			FailurePolicy::RecoverWith(target) => {
				let recovery = outcomes[target.0];
				recovery.may_no_match || recovery.may_fail
			}
		}
	} else {
		false
	};

	OutcomeSummary {
		may_no_match,
		may_fail,
	}
}

fn validate_outcome_policies(
	targets: &[Target],
	outcomes: &[OutcomeSummary],
) -> Result<(), HirError> {
	for target in targets {
		match &target.definition {
			TargetDefinition::Unit => {}
			TargetDefinition::Product(product) => {
				if product_may_fail(product, outcomes) && !product.propagate_failure {
					return Err(HirError::MissingOutcomePolicy {
						target: target.name.clone(),
						outcome: Outcome::Failed,
					});
				}
			}
			TargetDefinition::Category(category) => {
				let ordinary_may_no_match = category.members.iter().all(|member| {
					targets[member.0].input_type != target.input_type || outcomes[member.0].may_no_match
				});
				if ordinary_may_no_match && category.no_match == NoMatchPolicy::Unspecified {
					return Err(HirError::MissingOutcomePolicy {
						target: target.name.clone(),
						outcome: Outcome::NoMatch,
					});
				}
				let fallback_may_fail = if ordinary_may_no_match {
					match category.no_match {
						NoMatchPolicy::Otherwise(target) => outcomes[target.0].may_fail,
						NoMatchPolicy::Unspecified | NoMatchPolicy::Propagate => false,
					}
				} else {
					false
				};
				let committed_may_fail = fallback_may_fail
					|| category
						.members
						.iter()
						.any(|member| outcomes[member.0].may_fail);
				if committed_may_fail && category.failure == FailurePolicy::Unspecified {
					return Err(HirError::MissingOutcomePolicy {
						target: target.name.clone(),
						outcome: Outcome::Failed,
					});
				}
			}
		}
	}
	Ok(())
}

fn validate_policy_cycles(targets: &[Target]) -> Result<(), HirError> {
	fn visit(
		id: TargetId,
		targets: &[Target],
		states: &mut [u8],
		stack: &mut Vec<TargetId>,
	) -> Option<Vec<String>> {
		if states[id.0] == 1 {
			let start = stack.iter().position(|candidate| *candidate == id).unwrap();
			return Some(
				stack[start..]
					.iter()
					.map(|target| targets[target.0].name.clone())
					.collect(),
			);
		}
		if states[id.0] == 2 {
			return None;
		}

		states[id.0] = 1;
		stack.push(id);
		if let TargetDefinition::Category(category) = &targets[id.0].definition {
			for target in category.policy_targets() {
				if let Some(cycle) = visit(target, targets, states, stack) {
					return Some(cycle);
				}
			}
		}
		stack.pop();
		states[id.0] = 2;
		None
	}

	let mut states = vec![0; targets.len()];
	for index in 0..targets.len() {
		if let Some(targets) = visit(TargetId(index), targets, &mut states, &mut Vec::new()) {
			return Err(HirError::CyclicOutcomePolicies { targets });
		}
	}
	Ok(())
}

/// A complete, root-reachable build-time HIR and lowering graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hir {
	name: String,
	root: TargetId,
	targets: Vec<Target>,
	outcomes: Vec<OutcomeSummary>,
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

	/// Escaping outcomes computed for one resolved target.
	#[must_use]
	pub fn outcomes(&self, target: TargetId) -> OutcomeSummary {
		self.outcomes[target.0]
	}

	/// Escaping outcomes computed for the selected root.
	#[must_use]
	pub fn root_outcomes(&self) -> OutcomeSummary {
		self.outcomes(self.root)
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
			if let Some(recognition) = &target.recognition {
				match &recognition.item {
					SequenceItem::Node { source_type, .. } => writeln!(
						formatter,
						"  recognize {}: {}::{} nodes",
						recognition.role, source_type.language, source_type.name
					)?,
					SequenceItem::Token => {
						writeln!(formatter, "  recognize {}: tokens", recognition.role)?;
					}
				}
				for (index, element) in recognition.elements.iter().enumerate() {
					write!(formatter, "    {index}: ")?;
					match element {
						PatternElement::Exact { spelling, commit } => {
							write!(formatter, "exact {spelling:?}")?;
							if *commit {
								write!(formatter, " commit")?;
							}
						}
						PatternElement::NodeCapture {
							capture,
							source_type,
							cardinality,
							commit,
							..
						} => {
							write!(
								formatter,
								"capture {capture}: {cardinality} {}::{}",
								source_type.language, source_type.name
							)?;
							if *commit {
								write!(formatter, " commit")?;
							}
						}
						PatternElement::TokenCapture {
							capture,
							cardinality,
							commit,
						} => {
							write!(formatter, "capture {capture}: {cardinality} text")?;
							if *commit {
								write!(formatter, " commit")?;
							}
						}
					}
					writeln!(formatter)?;
				}
			}
			match &target.definition {
				TargetDefinition::Unit => writeln!(formatter, "  unit")?,
				TargetDefinition::Product(product) => {
					for field in &product.fields {
						match &field.value {
							FieldValue::Target { role, target, .. } => writeln!(
								formatter,
								"  {}: {} {} <- {}",
								field.name, field.cardinality, self.targets[target.0].name, role
							)?,
							FieldValue::Text { role, .. } => writeln!(
								formatter,
								"  {}: {} text <- {}",
								field.name, field.cardinality, role
							)?,
							FieldValue::CapturedTarget { capture, target } => writeln!(
								formatter,
								"  {}: {} {} <- capture {}",
								field.name, field.cardinality, self.targets[target.0].name, capture
							)?,
							FieldValue::CapturedText { capture } => writeln!(
								formatter,
								"  {}: {} text <- capture {}",
								field.name, field.cardinality, capture
							)?,
						}
					}
					if product.propagate_failure {
						writeln!(formatter, "  on Failed: propagate")?;
					}
				}
				TargetDefinition::Category(category) => {
					write!(formatter, "  category:")?;
					for member in &category.members {
						write!(formatter, " {}", self.targets[member.0].name)?;
					}
					writeln!(formatter)?;
					match category.no_match {
						NoMatchPolicy::Unspecified => {}
						NoMatchPolicy::Propagate => {
							writeln!(formatter, "  on NoMatch: propagate")?;
						}
						NoMatchPolicy::Otherwise(target) => writeln!(
							formatter,
							"  on NoMatch: otherwise {}",
							self.targets[target.0].name
						)?,
					}
					match category.failure {
						FailurePolicy::Unspecified => {}
						FailurePolicy::Propagate => {
							writeln!(formatter, "  on Failed: propagate")?;
						}
						FailurePolicy::RecoverWith(target) => writeln!(
							formatter,
							"  on Failed: recover with {}",
							self.targets[target.0].name
						)?,
					}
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
	/// Exact generated Rust identifier for the input syntax type.
	pub input_rust_name: String,
	/// Optional ordered structural recognition performed before construction.
	pub recognition: Option<Recognition>,
	/// Product fields or ordered category members.
	pub definition: TargetDefinition,
}

/// Ordered source-role recognition attached to one lowering target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recognition {
	/// Stable generated source-role name.
	pub role: String,
	/// Exact generated Rust identifier for the role marker type.
	pub role_rust_name: String,
	/// Kind of item projected from the repeated source role.
	pub item: SequenceItem,
	/// Complete ordered pattern matched against the projected role.
	pub elements: Vec<PatternElement>,
}

impl Recognition {
	fn capture(&self, id: u32) -> Option<&PatternElement> {
		self.elements.iter().find(|element| match element {
			PatternElement::NodeCapture { capture, .. }
			| PatternElement::TokenCapture { capture, .. } => *capture == id,
			PatternElement::Exact { .. } => false,
		})
	}
}

/// Item projected from a repeated source role for structural recognition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SequenceItem {
	/// Repeated generated syntax nodes.
	Node {
		/// Stable generated item AST type.
		source_type: AstTypeId,
		/// Exact generated Rust identifier for the item AST type.
		source_rust_name: String,
	},
	/// Repeated source token spellings.
	Token,
}

/// One element of an ordered structural recognition pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternElement {
	/// Match a node or token containing exactly one significant spelling.
	Exact {
		/// Required spelling.
		spelling: String,
		/// Whether a successful match commits the target.
		commit: bool,
	},
	/// Capture one node or the remaining nodes after a generated AST cast.
	NodeCapture {
		/// Pattern-local capture identity.
		capture: u32,
		/// Generated syntax type produced by the capture.
		source_type: AstTypeId,
		/// Exact generated Rust identifier for that syntax type.
		source_rust_name: String,
		/// One item or the complete remaining suffix.
		cardinality: Cardinality,
		/// Whether a successful capture commits the target.
		commit: bool,
	},
	/// Capture one token spelling or the remaining token spellings.
	TokenCapture {
		/// Pattern-local capture identity.
		capture: u32,
		/// One item or the complete remaining suffix.
		cardinality: Cardinality,
		/// Whether a successful capture commits the target.
		commit: bool,
	},
}

impl PatternElement {
	fn commit(&self) -> bool {
		match self {
			Self::Exact { commit, .. }
			| Self::NodeCapture { commit, .. }
			| Self::TokenCapture { commit, .. } => *commit,
		}
	}
}

/// Resolved shape of a target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetDefinition {
	/// A generated zero-field product.
	Unit,
	/// A generated product with ordered fields.
	Product(Product),
	/// An ordered generated sum with explicit outcome policies.
	Category(CategoryDefinition),
}

/// Resolved generated product and its escaping-failure declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
	/// Ordered generated fields.
	pub fields: Vec<Field>,
	/// Whether committed failure may escape to an enclosing category.
	pub propagate_failure: bool,
}

/// Resolved generated category, preserving ordinary matching order separately
/// from fallback and recovery targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryDefinition {
	/// Ordinary members in authored matching order.
	pub members: Vec<TargetId>,
	/// Behavior after every ordinary member returns `NoMatch`.
	pub no_match: NoMatchPolicy,
	/// Behavior after committed construction fails.
	pub failure: FailurePolicy,
}

impl CategoryDefinition {
	fn policy_targets(&self) -> impl Iterator<Item = TargetId> {
		let no_match = match self.no_match {
			NoMatchPolicy::Otherwise(target) => Some(target),
			NoMatchPolicy::Unspecified | NoMatchPolicy::Propagate => None,
		};
		let failure = match self.failure {
			FailurePolicy::RecoverWith(target) => Some(target),
			FailurePolicy::Unspecified | FailurePolicy::Propagate => None,
		};
		no_match.into_iter().chain(failure)
	}

	fn variant_targets(&self) -> Vec<TargetId> {
		let mut variants = self.members.clone();
		for target in self.policy_targets() {
			if !variants.contains(&target) {
				variants.push(target);
			}
		}
		variants
	}
}

/// Resolved behavior when every ordinary category member returns `NoMatch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoMatchPolicy {
	/// No behavior was declared. Validation accepts this only when the outcome
	/// cannot occur.
	Unspecified,
	/// Propagate `NoMatch` to the enclosing category.
	Propagate,
	/// Invoke a named fallback target on the category's original syntax input.
	Otherwise(TargetId),
}

/// Resolved behavior after committed construction failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailurePolicy {
	/// No behavior was declared. Validation accepts this only when the outcome
	/// cannot occur.
	Unspecified,
	/// Propagate failure to the enclosing category.
	Propagate,
	/// Invoke a named recovery target on the category's original syntax input.
	RecoverWith(TargetId),
}

/// A lowering outcome that can escape one target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
	/// The target did not commit to its syntax input.
	NoMatch,
	/// The target committed but construction failed.
	Failed,
}

impl fmt::Display for Outcome {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::NoMatch => formatter.write_str("NoMatch"),
			Self::Failed => formatter.write_str("Failed"),
		}
	}
}

/// Fixed-point summary of outcomes that can escape one target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutcomeSummary {
	/// Whether this target can return `NoMatch`.
	pub may_no_match: bool,
	/// Whether committed failure can escape this target.
	pub may_fail: bool,
}

impl OutcomeSummary {
	/// Whether neither lowering outcome can escape.
	#[must_use]
	pub const fn is_total(self) -> bool {
		!self.may_no_match && !self.may_fail
	}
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
		/// Exact generated Rust identifier for the role marker type.
		role_rust_name: String,
		/// Reachable dependent target.
		target: TargetId,
	},
	/// Extract source spelling from a token role.
	Text {
		/// Stable generated source-role name.
		role: String,
		/// Exact generated Rust identifier for the role marker type.
		role_rust_name: String,
	},
	/// Lower syntax nodes captured by the target's recognition pattern.
	CapturedTarget {
		/// Pattern-local capture identity.
		capture: u32,
		/// Reachable dependent target.
		target: TargetId,
	},
	/// Extract source spelling from a token capture.
	CapturedText {
		/// Pattern-local capture identity.
		capture: u32,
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
	/// A captured value was used outside the recognition callback that created it.
	#[error(
		"target `{target}` field `{field}` uses capture {capture} without structural recognition"
	)]
	CaptureOutsideRecognition {
		/// Product target.
		target: String,
		/// Product field.
		field: String,
		/// Pattern-local capture identity.
		capture: u32,
	},
	/// A captured value came from another recognition scope or no longer exists.
	#[error("target `{target}` field `{field}` refers to unknown capture {capture}")]
	UnknownCapture {
		/// Product target.
		target: String,
		/// Product field.
		field: String,
		/// Pattern-local capture identity.
		capture: u32,
	},
	/// A captured field disagreed with the capture's kind, type, or cardinality.
	#[error("target `{target}` field `{field}` uses capture {capture} with an incompatible shape")]
	IncompatibleCapture {
		/// Product target.
		target: String,
		/// Product field.
		field: String,
		/// Pattern-local capture identity.
		capture: u32,
	},
	/// A suffix capture appeared before the end of an ordered pattern.
	#[error("target `{target}` has a many capture at non-terminal pattern index {pattern_index}")]
	NonTerminalManyCapture {
		/// Lowering target.
		target: String,
		/// Zero-based pattern index.
		pattern_index: u32,
	},
	/// A target body attempted to attach more than one recognition layer.
	#[error("lowering target `{target}` attaches nested structural recognition")]
	NestedRecognition {
		/// Lowering target.
		target: String,
	},
	/// A category repeated one member target.
	#[error("lowering category `{target}` includes member `{member}` more than once")]
	DuplicateCategoryMember {
		/// Category target.
		target: String,
		/// Repeated member target.
		member: String,
	},
	/// A category declared two handlers for one outcome.
	#[error("lowering category `{target}` declares more than one {outcome} policy")]
	DuplicateOutcomePolicy {
		/// Category target.
		target: String,
		/// Duplicated outcome.
		outcome: Outcome,
	},
	/// A potentially escaping outcome has no explicit behavior.
	#[error("lowering target `{target}` can return {outcome} but declares no policy")]
	MissingOutcomePolicy {
		/// Target requiring an outcome policy.
		target: String,
		/// Potentially escaping outcome.
		outcome: Outcome,
	},
	/// A category policy target does not accept the category's original input.
	#[error(
		"lowering category `{target}` handles {outcome} with `{policy_target}`, which accepts {actual:?} instead of {expected:?}"
	)]
	IncompatiblePolicyInput {
		/// Category target.
		target: String,
		/// Outcome handled by the policy.
		outcome: Outcome,
		/// Incompatible policy target.
		policy_target: String,
		/// Category input type.
		expected: AstTypeId,
		/// Policy-target input type.
		actual: AstTypeId,
	},
	/// Outcome policies recursively invoke one another without consuming syntax.
	#[error("cyclic lowering outcome policies do not terminate: {targets:?}")]
	CyclicOutcomePolicies {
		/// Targets in the policy cycle.
		targets: Vec<String>,
	},
	/// The selected public root can still return a private control-flow outcome.
	#[error(
		"root lowering target `{target}` is not total (may_no_match={may_no_match}, may_fail={may_fail})"
	)]
	NonTotalRoot {
		/// Selected root target.
		target: String,
		/// Whether `NoMatch` can escape.
		may_no_match: bool,
		/// Whether committed failure can escape.
		may_fail: bool,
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
	/// Generated recursive values require one category root per family.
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
