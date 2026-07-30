use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use thiserror::Error;

use crate::{
	CodecId, CompositeOutput, ContentId, EntityId, InlineOutput, OutputMaterializer,
	OutputPersistence, ResolveError, SchemaId, ShapeId, ValueId,
};

/// Stable incremental identity shared by values, entities, and composites.
pub trait ValueIdentity {
	/// Returns this value's domain-separated incremental identity.
	fn value_id(&self) -> ValueId;
}

/// Immutable value which can be reconstructed from deterministic bytes.
pub trait PersistableValue: ValueIdentity + Clone + Send + Sync + 'static {
	/// Stable identity of this value's deterministic byte representation.
	const CODEC_ID: CodecId;

	/// Decode error produced by this value's codec.
	type DecodeError: std::error::Error + Send + Sync + 'static;

	/// Encodes this value deterministically.
	fn encode(&self) -> Vec<u8>;

	/// Encodes this value and returns the identity of the encoded value.
	///
	/// The default preserves implementations whose incremental identity is not
	/// derived from their persisted bytes. Values which derive their identity
	/// from `encode` should override this operation so one encoding can supply
	/// both results.
	fn encode_and_value_id(&self) -> (Vec<u8>, ValueId) {
		(self.encode(), self.value_id())
	}

	/// Reconstructs this value from deterministic bytes.
	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError>;
}

/// Descriptor selecting in-process-only artifact storage.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Transient;

/// Descriptor selecting deterministic durable artifact storage.
///
/// Selecting this descriptor requires the artifact to implement
/// [`PersistableValue`]:
///
/// ```compile_fail
/// use pulsars_compiler::{
///     Artifact, ContentId, Durable, SchemaId, ValueId, ValueIdentity,
/// };
///
/// #[derive(Clone)]
/// struct MissingCodec;
///
/// impl ValueIdentity for MissingCodec {
///     fn value_id(&self) -> ValueId {
///         ValueId::artifact(Self::SCHEMA_ID, self.content_id())
///     }
/// }
///
/// impl Artifact for MissingCodec {
///     type Persistence = Durable;
///
///     const SCHEMA_ID: SchemaId = SchemaId::new([1; 32]);
///
///     fn content_id(&self) -> ContentId {
///         ContentId::of_bytes(&[])
///     }
/// }
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Durable;

/// Immutable compiler artifact with schema-scoped content identity.
///
/// The planned `Artifact` derive implements this trait together with
/// [`ValueIdentity`], [`InputValue`], and [`OutputValue`].
pub trait Artifact: ValueIdentity + Clone + Send + Sync + 'static {
	/// Whether artifact contents are transient or durably reconstructible.
	type Persistence: ArtifactPersistence<Self>;

	/// Stable schema identity for this artifact kind.
	const SCHEMA_ID: SchemaId;

	/// Returns the allocation-independent content identity.
	fn content_id(&self) -> ContentId;
}

/// Artifact which can be reconstructed from deterministic bytes.
pub trait PersistableArtifact: Artifact + PersistableValue {}

impl<T> PersistableArtifact for T where T: Artifact + PersistableValue {}

pub struct ArtifactCodec<T: Artifact> {
	id: CodecId,
	encode: fn(&T) -> Arc<[u8]>,
	decode: fn(&[u8]) -> Result<T, ArtifactDecodeError>,
}

impl<T: Artifact> ArtifactCodec<T> {
	pub(crate) const fn id(&self) -> CodecId {
		self.id
	}

	pub(crate) fn encode(&self, value: &T) -> Arc<[u8]> {
		(self.encode)(value)
	}

	pub(crate) fn decode(&self, bytes: &[u8]) -> Result<T, ArtifactDecodeError> {
		(self.decode)(bytes)
	}
}

#[derive(Debug, Error)]
#[error("artifact {schema} using codec {codec} failed to decode: {source}")]
pub(crate) struct ArtifactDecodeError {
	schema: SchemaId,
	codec: CodecId,
	#[source]
	source: Box<dyn std::error::Error + Send + Sync + 'static>,
}

mod persistence {
	pub trait Sealed<T: super::Artifact> {
		fn codec() -> Option<super::ArtifactCodec<T>>;
	}
}

/// Sealed persistence policy accepted by one artifact type.
///
/// Artifact implementations select either [`Transient`] or [`Durable`].
/// `Durable` is available only when the artifact also implements
/// [`PersistableArtifact`].
pub trait ArtifactPersistence<T: Artifact>: persistence::Sealed<T> + Send + Sync + 'static {}

impl<T, P> ArtifactPersistence<T> for P
where
	T: Artifact,
	P: persistence::Sealed<T> + Send + Sync + 'static,
{
}

impl<T: Artifact> persistence::Sealed<T> for Transient {
	fn codec() -> Option<ArtifactCodec<T>> {
		None
	}
}

impl<T: PersistableArtifact> persistence::Sealed<T> for Durable {
	fn codec() -> Option<ArtifactCodec<T>> {
		Some(ArtifactCodec {
			id: T::CODEC_ID,
			encode: |value| value.encode().into(),
			decode: |bytes| {
				T::decode(bytes).map_err(|source| ArtifactDecodeError {
					schema: T::SCHEMA_ID,
					codec: T::CODEC_ID,
					source: Box::new(source),
				})
			},
		})
	}
}

pub(crate) fn artifact_codec<T: Artifact>() -> Option<ArtifactCodec<T>> {
	<T::Persistence as persistence::Sealed<T>>::codec()
}

/// Decode failure for framework-defined persistable scalar values.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ValueDecodeError {
	/// A unit value was encoded with unexpected payload bytes.
	#[error("unit value encoding must be empty")]
	NonEmptyUnit,
	/// A fixed-width scalar was encoded with the wrong number of bytes.
	#[error("{value} encoding must contain exactly {expected} bytes, found {actual}")]
	InvalidLength {
		/// Framework scalar whose bytes were being decoded.
		value: &'static str,
		/// Required canonical width.
		expected: usize,
		/// Width supplied by storage.
		actual: usize,
	},
	/// A boolean used a byte outside its canonical zero-or-one encoding.
	#[error("boolean encoding byte must be 0 or 1, found {0}")]
	InvalidBoolean(u8),
}

/// Stable typed handle to one logical artifact entity.
///
/// The compiler issues handles while resolving outputs and reconstructs them
/// while decoding durable output records. Callers may retain, copy, compare,
/// and inspect their identities, but cannot synthesize a typed handle from an
/// arbitrary [`EntityId`].
pub struct Entity<T: Artifact> {
	id: EntityId,
	marker: PhantomData<fn() -> T>,
}

impl<T: Artifact> Entity<T> {
	/// Reconstructs a framework-issued typed handle.
	#[must_use]
	pub(crate) const fn new(id: EntityId) -> Self {
		Self {
			id,
			marker: PhantomData,
		}
	}

	/// Returns the untyped logical entity identity.
	#[must_use]
	pub const fn id(self) -> EntityId {
		self.id
	}
}

impl<T: Artifact> Clone for Entity<T> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<T: Artifact> Copy for Entity<T> {}

impl<T: Artifact> PartialEq for Entity<T> {
	fn eq(&self, other: &Self) -> bool {
		self.id == other.id
	}
}

impl<T: Artifact> Eq for Entity<T> {}

impl<T: Artifact> PartialOrd for Entity<T> {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		Some(self.cmp(other))
	}
}

impl<T: Artifact> Ord for Entity<T> {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		self.id.cmp(&other.id)
	}
}

impl<T: Artifact> Hash for Entity<T> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.id.hash(state);
	}
}

impl<T: Artifact> fmt::Debug for Entity<T> {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_tuple("Entity")
			.field(&T::SCHEMA_ID)
			.field(&self.id)
			.finish()
	}
}

impl<T: Artifact> ValueIdentity for Entity<T> {
	fn value_id(&self) -> ValueId {
		ValueId::entity(T::SCHEMA_ID, self.id)
	}
}

/// Value shape accepted by a resolver input.
pub trait InputValue: Clone + Send + Sync + 'static {
	/// Stable identity of this complete input shape.
	const SHAPE_ID: ShapeId;

	/// Representation supplied to one resolver invocation.
	type Resolved: ValueIdentity + Clone + Send + Sync + 'static;
}

/// Value shape produced by a successful resolver.
pub trait OutputValue: ValueIdentity + Clone + Send + Sync + 'static {
	/// Canonical durable-output policy for this complete shape.
	type Persistence: OutputPersistence<Self>;

	/// Stable identity of this complete output shape.
	const SHAPE_ID: ShapeId;

	/// Representation returned after engine materialization.
	type Resolved: ValueIdentity + Clone + Send + Sync + 'static;

	/// Estimates heap storage retained indirectly by one resolved value.
	///
	/// The engine adds the resolved value's inline size separately. Custom
	/// output shapes may retain the default when they own no indirect storage.
	#[doc(hidden)]
	fn retained_heap_size(_: &Self::Resolved) -> usize {
		0
	}

	/// Recursively materializes this raw output into its resolved representation.
	#[doc(hidden)]
	fn materialize(
		self,
		materializer: &mut OutputMaterializer<'_>,
	) -> Result<Self::Resolved, ResolveError>;
}

/// Ordered, multiplicity-preserving collection shape.
#[derive(Clone, Debug)]
pub struct Many<T>(Arc<[T]>);

impl<T> Many<T> {
	/// Constructs an ordered collection.
	#[must_use]
	pub fn new(values: impl Into<Vec<T>>) -> Self {
		Self(values.into().into())
	}

	/// Returns the number of members.
	#[must_use]
	pub fn len(&self) -> usize {
		self.0.len()
	}

	/// Returns true when this collection has no members.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	/// Iterates over members in their declared order.
	pub fn iter(&self) -> std::slice::Iter<'_, T> {
		self.0.iter()
	}
}

impl<T> Deref for Many<T> {
	type Target = [T];

	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

impl<T: ValueIdentity> PartialEq for Many<T> {
	fn eq(&self, other: &Self) -> bool {
		self
			.iter()
			.map(ValueIdentity::value_id)
			.eq(other.iter().map(ValueIdentity::value_id))
	}
}

impl<T: ValueIdentity> Eq for Many<T> {}

impl<T> From<Vec<T>> for Many<T> {
	fn from(values: Vec<T>) -> Self {
		Self::new(values)
	}
}

impl<T> FromIterator<T> for Many<T> {
	fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
		Self::new(iter.into_iter().collect::<Vec<_>>())
	}
}

impl<T: ValueIdentity> ValueIdentity for Many<T> {
	fn value_id(&self) -> ValueId {
		ValueId::composite(
			b"pulsars/compiler/value/many/v1",
			self.iter().map(ValueIdentity::value_id),
		)
	}
}

impl<T: InputValue> InputValue for Many<T> {
	const SHAPE_ID: ShapeId = ShapeId::composite("many", &[T::SHAPE_ID]);
	type Resolved = Many<T::Resolved>;
}

impl<T: OutputValue> OutputValue for Many<T> {
	type Persistence = CompositeOutput;

	const SHAPE_ID: ShapeId = ShapeId::composite("many", &[T::SHAPE_ID]);
	type Resolved = Many<T::Resolved>;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		shared_allocation_size(
			value
				.len()
				.saturating_mul(std::mem::size_of::<T::Resolved>())
				.saturating_add(
					value
						.iter()
						.map(T::retained_heap_size)
						.fold(0, usize::saturating_add),
				),
		)
	}

	fn materialize(
		self,
		materializer: &mut OutputMaterializer<'_>,
	) -> Result<Self::Resolved, ResolveError> {
		let mut resolved = Vec::with_capacity(self.len());
		for (index, value) in self.iter().cloned().enumerate() {
			let mut child = materializer.position(index);
			resolved.push(value.materialize(&mut child)?);
		}
		Ok(Many::new(resolved))
	}
}

/// Canonically ordered, identity-deduplicated collection shape.
#[derive(Clone, Debug)]
pub struct Set<T>(Arc<[T]>);

impl<T: ValueIdentity> Set<T> {
	/// Constructs a canonical set ordered and deduplicated by stable value identity.
	#[must_use]
	pub fn new(values: impl Into<Vec<T>>) -> Self {
		let mut values: Vec<(ValueId, T)> = values
			.into()
			.into_iter()
			.map(|value| (value.value_id(), value))
			.collect();
		values.sort_by_key(|(identity, _)| *identity);
		values.dedup_by_key(|(identity, _)| *identity);
		Self(
			values
				.into_iter()
				.map(|(_, value)| value)
				.collect::<Vec<_>>()
				.into(),
		)
	}

	/// Returns the number of canonical members.
	#[must_use]
	pub fn len(&self) -> usize {
		self.0.len()
	}

	/// Returns true when this set has no members.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	/// Iterates over members in canonical identity order.
	pub fn iter(&self) -> std::slice::Iter<'_, T> {
		self.0.iter()
	}
}

impl<T> Deref for Set<T> {
	type Target = [T];

	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

impl<T: ValueIdentity> PartialEq for Set<T> {
	fn eq(&self, other: &Self) -> bool {
		self
			.iter()
			.map(ValueIdentity::value_id)
			.eq(other.iter().map(ValueIdentity::value_id))
	}
}

impl<T: ValueIdentity> Eq for Set<T> {}

impl<T: ValueIdentity> From<Vec<T>> for Set<T> {
	fn from(values: Vec<T>) -> Self {
		Self::new(values)
	}
}

impl<T: ValueIdentity> FromIterator<T> for Set<T> {
	fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
		Self::new(iter.into_iter().collect::<Vec<_>>())
	}
}

impl<T: ValueIdentity> ValueIdentity for Set<T> {
	fn value_id(&self) -> ValueId {
		ValueId::composite(
			b"pulsars/compiler/value/set/v1",
			self.iter().map(ValueIdentity::value_id),
		)
	}
}

impl<T: InputValue> InputValue for Set<T> {
	const SHAPE_ID: ShapeId = ShapeId::composite("set", &[T::SHAPE_ID]);
	type Resolved = Set<T::Resolved>;
}

impl<T: OutputValue> OutputValue for Set<T> {
	type Persistence = CompositeOutput;

	const SHAPE_ID: ShapeId = ShapeId::composite("set", &[T::SHAPE_ID]);
	type Resolved = Set<T::Resolved>;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		shared_allocation_size(
			value
				.len()
				.saturating_mul(std::mem::size_of::<T::Resolved>())
				.saturating_add(
					value
						.iter()
						.map(T::retained_heap_size)
						.fold(0, usize::saturating_add),
				),
		)
	}

	fn materialize(
		self,
		materializer: &mut OutputMaterializer<'_>,
	) -> Result<Self::Resolved, ResolveError> {
		let mut resolved = Vec::with_capacity(self.len());
		for value in self.iter().cloned() {
			let identity = value.value_id();
			let mut child = materializer.member(identity);
			resolved.push(value.materialize(&mut child)?);
		}
		Ok(Set::new(resolved))
	}
}

impl<T: ValueIdentity> ValueIdentity for Option<T> {
	fn value_id(&self) -> ValueId {
		match self {
			Some(value) => {
				ValueId::composite(b"pulsars/compiler/value/option/some/v1", [value.value_id()])
			}
			None => ValueId::composite(b"pulsars/compiler/value/option/none/v1", std::iter::empty()),
		}
	}
}

impl<T: InputValue> InputValue for Option<T> {
	const SHAPE_ID: ShapeId = ShapeId::composite("option", &[T::SHAPE_ID]);
	type Resolved = Option<T::Resolved>;
}

impl<T: OutputValue> OutputValue for Option<T> {
	type Persistence = CompositeOutput;

	const SHAPE_ID: ShapeId = ShapeId::composite("option", &[T::SHAPE_ID]);
	type Resolved = Option<T::Resolved>;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		value.as_ref().map_or(0, T::retained_heap_size)
	}

	fn materialize(
		self,
		materializer: &mut OutputMaterializer<'_>,
	) -> Result<Self::Resolved, ResolveError> {
		match self {
			Some(value) => {
				let mut child = materializer.optional();
				value.materialize(&mut child).map(Some)
			}
			None => Ok(None),
		}
	}
}

impl<T: ValueIdentity> ValueIdentity for Arc<T> {
	fn value_id(&self) -> ValueId {
		self.as_ref().value_id()
	}
}

macro_rules! scalar_value {
	($type:ty, $shape:expr, $domain:expr, $bytes:expr) => {
		impl ValueIdentity for $type {
			fn value_id(&self) -> ValueId {
				let bytes = $bytes(self);
				ValueId::scalar($domain, bytes.as_ref())
			}
		}

		impl InputValue for $type {
			const SHAPE_ID: ShapeId = ShapeId::named($shape);
			type Resolved = Self;
		}

		impl OutputValue for $type {
			type Persistence = InlineOutput;

			const SHAPE_ID: ShapeId = ShapeId::named($shape);
			type Resolved = Self;

			fn materialize(self, _: &mut OutputMaterializer<'_>) -> Result<Self::Resolved, ResolveError> {
				Ok(self)
			}
		}
	};
}

scalar_value!(
	(),
	"pulsars/compiler/shape/unit/v1",
	b"pulsars/compiler/value/unit/v1",
	|_: &()| []
);

impl PersistableValue for () {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/value/unit", 1);

	type DecodeError = ValueDecodeError;

	fn encode(&self) -> Vec<u8> {
		Vec::new()
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		if bytes.is_empty() {
			Ok(())
		} else {
			Err(ValueDecodeError::NonEmptyUnit)
		}
	}
}
scalar_value!(
	bool,
	"pulsars/compiler/shape/bool/v1",
	b"pulsars/compiler/value/bool/v1",
	|value: &bool| [u8::from(*value)]
);

impl PersistableValue for bool {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/value/bool", 1);

	type DecodeError = ValueDecodeError;

	fn encode(&self) -> Vec<u8> {
		vec![u8::from(*self)]
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		if bytes.len() != 1 {
			return Err(ValueDecodeError::InvalidLength {
				value: "bool",
				expected: 1,
				actual: bytes.len(),
			});
		}
		match bytes[0] {
			0 => Ok(false),
			1 => Ok(true),
			value => Err(ValueDecodeError::InvalidBoolean(value)),
		}
	}
}

macro_rules! integer_value {
	($($type:ty),+ $(,)?) => {
		$(
			scalar_value!(
				$type,
				concat!("pulsars/compiler/shape/", stringify!($type), "/v1"),
				concat!("pulsars/compiler/value/", stringify!($type), "/v1").as_bytes(),
				|value: &$type| value.to_le_bytes()
			);

			impl PersistableValue for $type {
				const CODEC_ID: CodecId = CodecId::declared(
					concat!("pulsars/compiler/value/", stringify!($type)),
					1,
				);

				type DecodeError = ValueDecodeError;

				fn encode(&self) -> Vec<u8> {
					self.to_le_bytes().to_vec()
				}

				fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
					let bytes = bytes.try_into().map_err(|_| ValueDecodeError::InvalidLength {
						value: stringify!($type),
						expected: std::mem::size_of::<$type>(),
						actual: bytes.len(),
					})?;
					Ok(<$type>::from_le_bytes(bytes))
				}
			}
		)+
	};
}

integer_value!(u8, u16, u32, u64, u128, i8, i16, i32, i64, i128);

impl ValueIdentity for String {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(b"pulsars/compiler/value/string/v1", self.as_bytes())
	}
}

impl InputValue for String {
	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/string/v1");
	type Resolved = Self;
}

impl OutputValue for String {
	type Persistence = InlineOutput;

	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/string/v1");
	type Resolved = Self;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		value.capacity()
	}

	fn materialize(self, _: &mut OutputMaterializer<'_>) -> Result<Self::Resolved, ResolveError> {
		Ok(self)
	}
}

impl PersistableValue for String {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/value/utf8", 1);

	type DecodeError = std::string::FromUtf8Error;

	fn encode(&self) -> Vec<u8> {
		self.as_bytes().to_vec()
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		Self::from_utf8(bytes.to_vec())
	}
}

impl ValueIdentity for Arc<str> {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(b"pulsars/compiler/value/string/v1", self.as_bytes())
	}
}

impl InputValue for Arc<str> {
	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/string/v1");
	type Resolved = Self;
}

impl OutputValue for Arc<str> {
	type Persistence = InlineOutput;

	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/string/v1");
	type Resolved = Self;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		shared_allocation_size(value.len())
	}

	fn materialize(self, _: &mut OutputMaterializer<'_>) -> Result<Self::Resolved, ResolveError> {
		Ok(self)
	}
}

impl PersistableValue for Arc<str> {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/value/utf8", 1);

	type DecodeError = std::string::FromUtf8Error;

	fn encode(&self) -> Vec<u8> {
		self.as_bytes().to_vec()
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		String::from_utf8(bytes.to_vec()).map(Arc::from)
	}
}

impl ValueIdentity for Arc<[u8]> {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(b"pulsars/compiler/value/bytes/v1", self.as_ref())
	}
}

impl InputValue for Arc<[u8]> {
	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/bytes/v1");
	type Resolved = Self;
}

impl OutputValue for Arc<[u8]> {
	type Persistence = InlineOutput;

	const SHAPE_ID: ShapeId = ShapeId::named("pulsars/compiler/shape/bytes/v1");
	type Resolved = Self;

	fn retained_heap_size(value: &Self::Resolved) -> usize {
		shared_allocation_size(value.len())
	}

	fn materialize(self, _: &mut OutputMaterializer<'_>) -> Result<Self::Resolved, ResolveError> {
		Ok(self)
	}
}

impl PersistableValue for Arc<[u8]> {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/value/bytes", 1);

	type DecodeError = std::convert::Infallible;

	fn encode(&self) -> Vec<u8> {
		self.to_vec()
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		Ok(Arc::from(bytes))
	}
}

macro_rules! tuple_value {
	($domain:literal; $($type:ident $index:tt),+ $(,)?) => {
		impl<$($type: ValueIdentity),+> ValueIdentity for ($($type,)+) {
			fn value_id(&self) -> ValueId {
				ValueId::composite(
					concat!("pulsars/compiler/value/tuple/", $domain, "/v1").as_bytes(),
					[$(self.$index.value_id()),+],
				)
			}
		}

		impl<$($type: InputValue),+> InputValue for ($($type,)+) {
			const SHAPE_ID: ShapeId = ShapeId::composite(
				concat!("tuple/", $domain),
				&[$($type::SHAPE_ID),+],
			);
			type Resolved = ($($type::Resolved,)+);
		}

		impl<$($type: OutputValue),+> OutputValue for ($($type,)+) {
			type Persistence = CompositeOutput;

			const SHAPE_ID: ShapeId = ShapeId::composite(
				concat!("tuple/", $domain),
				&[$($type::SHAPE_ID),+],
			);
			type Resolved = ($($type::Resolved,)+);

			fn retained_heap_size(value: &Self::Resolved) -> usize {
				0_usize$(.saturating_add($type::retained_heap_size(&value.$index)))+
			}

			fn materialize(
				self,
				materializer: &mut OutputMaterializer<'_>,
			) -> Result<Self::Resolved, ResolveError> {
				Ok(($({
					let mut child = materializer.field($index);
					self.$index.materialize(&mut child)?
				},)+))
			}
		}
	};
}

tuple_value!("2"; A 0, B 1);
tuple_value!("3"; A 0, B 1, C 2);
tuple_value!("4"; A 0, B 1, C 2, D 3);
tuple_value!("5"; A 0, B 1, C 2, D 3, E 4);
tuple_value!("6"; A 0, B 1, C 2, D 3, E 4, F 5);
tuple_value!("7"; A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_value!("8"; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);

fn shared_allocation_size(payload: usize) -> usize {
	payload.saturating_add(2_usize.saturating_mul(std::mem::size_of::<usize>()))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::{
		artifact_codec, shared_allocation_size, Artifact, Durable, Many, OutputValue,
		PersistableArtifact, PersistableValue, Set, Transient, ValueDecodeError, ValueIdentity,
	};
	use crate::{CodecId, ContentId, SchemaId, ValueId};

	#[derive(Clone)]
	struct Syntax(Arc<str>);

	impl ValueIdentity for Syntax {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Syntax {
		type Persistence = Transient;

		const SCHEMA_ID: SchemaId = SchemaId::new([41; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct Hir(Arc<str>);

	impl ValueIdentity for Hir {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Hir {
		type Persistence = Durable;

		const SCHEMA_ID: SchemaId = SchemaId::new([42; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl PersistableValue for Hir {
		const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/test/hir", 1);

		type DecodeError = std::string::FromUtf8Error;

		fn encode(&self) -> Vec<u8> {
			self.0.as_bytes().to_vec()
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			String::from_utf8(bytes.to_vec()).map(|value| Self(value.into()))
		}
	}

	fn assert_transient<T: Artifact<Persistence = Transient>>() {}

	fn assert_durable<T>()
	where
		T: Artifact<Persistence = Durable> + PersistableArtifact,
	{
	}

	fn assert_round_trip<T>(value: T)
	where
		T: PersistableValue + std::fmt::Debug + Eq,
	{
		let first = value.encode();
		let second = value.encode();
		assert_eq!(first, second);
		assert_eq!(
			T::decode(&first).expect("framework scalar should decode"),
			value,
		);
	}

	#[test]
	fn many_preserves_order_and_multiplicity() {
		let values = Many::new(vec![3_u64, 1, 3]);
		assert_eq!(&*values, &[3, 1, 3]);
		assert_ne!(values.value_id(), Many::new(vec![1_u64, 3, 3]).value_id());
	}

	#[test]
	fn set_canonicalizes_order_and_duplicates() {
		let left = Set::new(vec![3_u64, 1, 3]);
		let right = Set::new(vec![1_u64, 3]);
		assert_eq!(left, right);
		assert_eq!(left.value_id(), right.value_id());
	}

	#[test]
	fn arc_string_and_string_share_semantic_identity() {
		let owned = String::from("hello");
		let shared: Arc<str> = Arc::from("hello");
		assert_eq!(owned.value_id(), shared.value_id());
		assert_eq!(
			<String as PersistableValue>::CODEC_ID,
			<Arc<str> as PersistableValue>::CODEC_ID,
		);
	}

	#[test]
	fn retained_heap_size_composes_framework_owned_output_shapes() {
		let mut first = String::with_capacity(32);
		first.push_str("first");
		let first_capacity = first.capacity();
		let mut second = String::with_capacity(48);
		second.push_str("second");
		let second_capacity = second.capacity();
		let values = Many::new(vec![first, second]);
		let expected =
			shared_allocation_size(2 * std::mem::size_of::<String>() + first_capacity + second_capacity);
		assert_eq!(
			<Many<String> as OutputValue>::retained_heap_size(&values),
			expected,
		);

		let text: Arc<str> = Arc::from("hello");
		let bytes: Arc<[u8]> = Arc::from([1, 2, 3]);
		assert_eq!(
			<(Arc<str>, Arc<[u8]>) as OutputValue>::retained_heap_size(&(text.clone(), bytes.clone(),)),
			shared_allocation_size(text.len()) + shared_allocation_size(bytes.len()),
		);
	}

	#[test]
	fn framework_persistable_values_round_trip_deterministically() {
		assert_round_trip(false);
		assert_round_trip(true);
		assert_round_trip(u8::MIN);
		assert_round_trip(u8::MAX);
		assert_round_trip(u16::MIN);
		assert_round_trip(u16::MAX);
		assert_round_trip(u32::MIN);
		assert_round_trip(u32::MAX);
		assert_round_trip(u64::MIN);
		assert_round_trip(u64::MAX);
		assert_round_trip(u128::MIN);
		assert_round_trip(u128::MAX);
		assert_round_trip(i8::MIN);
		assert_round_trip(i8::MAX);
		assert_round_trip(i16::MIN);
		assert_round_trip(i16::MAX);
		assert_round_trip(i32::MIN);
		assert_round_trip(i32::MAX);
		assert_round_trip(i64::MIN);
		assert_round_trip(i64::MAX);
		assert_round_trip(i128::MIN);
		assert_round_trip(i128::MAX);

		let text = String::from("hello");
		assert_eq!(
			String::decode(&text.encode()).expect("string should decode"),
			text,
		);

		let bytes: Arc<[u8]> = Arc::from([1, 2, 3]);
		assert_eq!(
			Arc::<[u8]>::decode(&bytes.encode()).expect("bytes should decode"),
			bytes,
		);

		assert_eq!(<()>::decode(&[]).expect("empty unit should decode"), ());
		assert!(matches!(
			<()>::decode(&[1]),
			Err(ValueDecodeError::NonEmptyUnit),
		));
	}

	#[test]
	fn fixed_width_scalar_codecs_reject_non_canonical_bytes() {
		assert!(matches!(
			bool::decode(&[]),
			Err(ValueDecodeError::InvalidLength {
				value: "bool",
				expected: 1,
				actual: 0,
			}),
		));
		assert!(matches!(
			bool::decode(&[2]),
			Err(ValueDecodeError::InvalidBoolean(2)),
		));
		assert!(matches!(
			u32::decode(&[1, 2, 3]),
			Err(ValueDecodeError::InvalidLength {
				value: "u32",
				expected: 4,
				actual: 3,
			}),
		));
	}

	#[test]
	fn scalar_codec_identities_are_type_scoped() {
		assert_ne!(
			<u32 as PersistableValue>::CODEC_ID,
			<i32 as PersistableValue>::CODEC_ID,
		);
		assert_ne!(
			<bool as PersistableValue>::CODEC_ID,
			<u8 as PersistableValue>::CODEC_ID,
		);
	}

	#[test]
	fn artifact_persistence_is_an_explicit_compile_time_choice() {
		assert_transient::<Syntax>();
		assert_durable::<Hir>();
		assert!(artifact_codec::<Syntax>().is_none());

		let hir = Hir(Arc::from("command"));
		let codec = artifact_codec::<Hir>().expect("durable artifact should expose its codec");
		assert_eq!(codec.id(), <Hir as PersistableValue>::CODEC_ID);

		let first = codec.encode(&hir);
		let second = codec.encode(&hir);
		assert_eq!(first, second);
		assert_eq!(codec.decode(&first).expect("HIR should decode"), hir);

		let error = codec
			.decode(&[0xff])
			.expect_err("invalid UTF-8 should retain the leaf error");
		assert_eq!(error.schema, Hir::SCHEMA_ID);
		assert_eq!(error.codec, <Hir as PersistableValue>::CODEC_ID);
		assert!(error
			.source
			.downcast_ref::<std::string::FromUtf8Error>()
			.is_some());
	}
}
