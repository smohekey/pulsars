use std::any::{type_name, Any, TypeId};
use std::error::Error;
use std::sync::Arc;

use thiserror::Error;

use crate::records::decode_artifact_record;
use crate::value::artifact_codec;
use crate::{
	Artifact, CodecId, ContentId, Entity, EntityId, Many, OutputValue, PersistableValue, RecordKey,
	SchemaId, Set, StorageError, Transient, ValueId, ValueIdentity,
};

type BoxError = Box<dyn Error + Send + Sync + 'static>;

/// Descriptor for a persistable inline output leaf.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct InlineOutput;

/// Descriptor for an artifact output leaf.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ArtifactOutput;

/// Descriptor for a framework-owned composite output shape.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CompositeOutput;

pub struct OutputCodec<O: OutputValue> {
	id: CodecId,
	encode: fn(&O::Resolved, &mut Encoder),
	decode: for<'a> fn(&mut Decoder<'a>) -> Result<O::Resolved, OutputDecodeError>,
	artifacts: fn(&O::Resolved, &mut Vec<ArtifactHydrator>),
}

pub(crate) struct HydratedArtifact {
	pub(crate) value: Arc<dyn Any + Send + Sync + 'static>,
	pub(crate) type_id: TypeId,
	pub(crate) type_name: &'static str,
}

#[derive(Clone, Copy)]
pub(crate) struct ArtifactHydrator {
	pub(crate) schema: SchemaId,
	pub(crate) entity: EntityId,
	pub(crate) type_id: TypeId,
	pub(crate) type_name: &'static str,
	codec: CodecId,
	decode: fn(ContentId, &[u8]) -> Result<HydratedArtifact, StorageError>,
}

impl ArtifactHydrator {
	fn new<T: Artifact>(entity: Entity<T>) -> Self {
		let codec = artifact_codec::<T>().expect("a durable artifact output retains its codec");
		Self {
			schema: T::SCHEMA_ID,
			entity: entity.id(),
			type_id: TypeId::of::<T>(),
			type_name: type_name::<T>(),
			codec: codec.id(),
			decode: |content, bytes| {
				let codec = artifact_codec::<T>().expect("a durable artifact output retains its codec");
				let value = decode_artifact_record(&codec, content, bytes)?;
				Ok(HydratedArtifact {
					value: Arc::new(value),
					type_id: TypeId::of::<T>(),
					type_name: type_name::<T>(),
				})
			},
		}
	}

	pub(crate) fn key(self, content: ContentId) -> RecordKey {
		RecordKey::Artifact {
			schema: self.schema,
			codec: self.codec,
			content,
		}
	}

	pub(crate) fn hydrate(
		self,
		content: ContentId,
		bytes: &[u8],
	) -> Result<HydratedArtifact, StorageError> {
		(self.decode)(content, bytes)
	}
}

mod sealed {
	use crate::OutputValue;

	pub trait Sealed<O: OutputValue> {
		fn codec() -> Option<super::OutputCodec<O>>;
	}
}

/// Sealed durable-encoding policy selected by one output value shape.
///
/// Framework scalar, artifact, and composite implementations select the
/// corresponding hidden descriptor. Unsupported custom shapes may select
/// [`Transient`].
pub trait OutputPersistence<O: OutputValue>: sealed::Sealed<O> + Send + Sync + 'static {
	/// Returns the recursive output codec identity, or `None` when transient.
	#[doc(hidden)]
	fn codec_id() -> Option<CodecId>;
}

impl<O, P> OutputPersistence<O> for P
where
	O: OutputValue,
	P: sealed::Sealed<O> + Send + Sync + 'static,
{
	fn codec_id() -> Option<CodecId> {
		<P as sealed::Sealed<O>>::codec().map(|codec| codec.id)
	}
}

impl<O: OutputValue> sealed::Sealed<O> for Transient {
	fn codec() -> Option<OutputCodec<O>> {
		None
	}
}

impl<O> sealed::Sealed<O> for InlineOutput
where
	O: OutputValue<Resolved = O> + PersistableValue,
{
	fn codec() -> Option<OutputCodec<O>> {
		Some(OutputCodec {
			id: CodecId::output(O::SHAPE_ID, &[O::CODEC_ID]),
			encode: |value, encoder| {
				let bytes = value.encode();
				encoder.write_len(bytes.len());
				encoder.write(&bytes);
			},
			decode: |decoder| {
				let length = decoder.read_len()?;
				let bytes = decoder.read_exact(length)?;
				O::decode(bytes).map_err(|source| OutputDecodeError::Value {
					codec: O::CODEC_ID,
					source: Box::new(source),
				})
			},
			artifacts: |_, _| {},
		})
	}
}

impl<O> sealed::Sealed<O> for ArtifactOutput
where
	O: Artifact + OutputValue<Resolved = Entity<O>>,
{
	fn codec() -> Option<OutputCodec<O>> {
		let artifact_codec = artifact_codec::<O>()?;
		Some(OutputCodec {
			id: CodecId::output(O::SHAPE_ID, &[artifact_codec.id()]),
			encode: |entity, encoder| encoder.write(entity.id().as_bytes()),
			decode: |decoder| {
				let mut bytes = [0; 32];
				bytes.copy_from_slice(decoder.read_exact(32)?);
				Ok(Entity::new(EntityId::new(bytes)))
			},
			artifacts: |entity, artifacts| {
				artifacts.push(ArtifactHydrator::new::<O>(*entity));
			},
		})
	}
}

impl<T> sealed::Sealed<Option<T>> for CompositeOutput
where
	T: OutputValue,
{
	fn codec() -> Option<OutputCodec<Option<T>>> {
		let child = output_codec::<T>()?;
		Some(OutputCodec {
			id: CodecId::output(<Option<T>>::SHAPE_ID, &[child.id]),
			encode: |value, encoder| match value {
				Some(value) => {
					encoder.write(&[1]);
					(output_codec::<T>().expect("durable child codec").encode)(value, encoder);
				}
				None => encoder.write(&[0]),
			},
			decode: |decoder| match decoder.read_byte()? {
				0 => Ok(None),
				1 => (output_codec::<T>().expect("durable child codec").decode)(decoder).map(Some),
				tag => Err(OutputDecodeError::InvalidOptionTag(tag)),
			},
			artifacts: |value, artifacts| {
				if let Some(value) = value {
					(output_codec::<T>().expect("durable child codec").artifacts)(value, artifacts);
				}
			},
		})
	}
}

impl<T> sealed::Sealed<Many<T>> for CompositeOutput
where
	T: OutputValue,
{
	fn codec() -> Option<OutputCodec<Many<T>>> {
		let child = output_codec::<T>()?;
		Some(OutputCodec {
			id: CodecId::output(<Many<T>>::SHAPE_ID, &[child.id]),
			encode: |values, encoder| {
				encoder.write_len(values.len());
				for value in values.iter() {
					(output_codec::<T>().expect("durable child codec").encode)(value, encoder);
				}
			},
			decode: |decoder| {
				let length = decoder.read_len()?;
				let mut values = Vec::new();
				for _ in 0..length {
					values.push((output_codec::<T>().expect("durable child codec").decode)(
						decoder,
					)?);
				}
				Ok(Many::new(values))
			},
			artifacts: |values, artifacts| {
				for value in values.iter() {
					(output_codec::<T>().expect("durable child codec").artifacts)(value, artifacts);
				}
			},
		})
	}
}

impl<T> sealed::Sealed<Set<T>> for CompositeOutput
where
	T: OutputValue,
{
	fn codec() -> Option<OutputCodec<Set<T>>> {
		let child = output_codec::<T>()?;
		Some(OutputCodec {
			id: CodecId::output(<Set<T>>::SHAPE_ID, &[child.id]),
			encode: |values, encoder| {
				encoder.write_len(values.len());
				for value in values.iter() {
					(output_codec::<T>().expect("durable child codec").encode)(value, encoder);
				}
			},
			decode: |decoder| {
				let length = decoder.read_len()?;
				let mut values = Vec::new();
				let mut previous = None;
				for index in 0..length {
					let value = (output_codec::<T>().expect("durable child codec").decode)(decoder)?;
					let identity = value.value_id();
					if let Some(prior) = previous
						&& prior >= identity
					{
						return Err(OutputDecodeError::NonCanonicalSet {
							index,
							previous: prior,
							current: identity,
						});
					}
					previous = Some(identity);
					values.push(value);
				}
				Ok(Set::new(values))
			},
			artifacts: |values, artifacts| {
				for value in values.iter() {
					(output_codec::<T>().expect("durable child codec").artifacts)(value, artifacts);
				}
			},
		})
	}
}

macro_rules! tuple_output_codec {
	($($type:ident $index:tt),+ $(,)?) => {
		impl<$($type: OutputValue),+> sealed::Sealed<($($type,)+)> for CompositeOutput {
			fn codec() -> Option<OutputCodec<($($type,)+)>> {
				let children = [$(output_codec::<$type>()?.id),+];
				Some(OutputCodec {
					id: CodecId::output(<($($type,)+)>::SHAPE_ID, &children),
					encode: |value, encoder| {
						$(
							(output_codec::<$type>().expect("durable child codec").encode)(
								&value.$index,
								encoder,
							);
						)+
					},
					decode: |decoder| {
						Ok(($(
							(output_codec::<$type>().expect("durable child codec").decode)(decoder)?,
						)+))
					},
					artifacts: |value, artifacts| {
						$(
							(output_codec::<$type>().expect("durable child codec").artifacts)(
								&value.$index,
								artifacts,
							);
						)+
					},
				})
			}
		}
	};
}

tuple_output_codec!(A 0, B 1);
tuple_output_codec!(A 0, B 1, C 2);
tuple_output_codec!(A 0, B 1, C 2, D 3);
tuple_output_codec!(A 0, B 1, C 2, D 3, E 4);
tuple_output_codec!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple_output_codec!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_output_codec!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);

fn output_codec<O: OutputValue>() -> Option<OutputCodec<O>> {
	<O::Persistence as sealed::Sealed<O>>::codec()
}

pub(crate) fn output_codec_id<O: OutputValue>() -> Option<CodecId> {
	output_codec::<O>().map(|codec| codec.id)
}

pub(crate) fn encode_output<O: OutputValue>(value: &O::Resolved) -> Option<(CodecId, Arc<[u8]>)> {
	let codec = output_codec::<O>()?;
	let mut encoder = Encoder::default();
	(codec.encode)(value, &mut encoder);
	Some((codec.id, encoder.bytes.into()))
}

pub(crate) fn decode_output<O: OutputValue>(
	codec_id: CodecId,
	bytes: &[u8],
) -> Result<Option<O::Resolved>, OutputDecodeError> {
	let Some(codec) = output_codec::<O>() else {
		return Ok(None);
	};
	if codec.id != codec_id {
		return Ok(None);
	}
	let mut decoder = Decoder::new(bytes);
	let value = (codec.decode)(&mut decoder)?;
	if decoder.remaining() != 0 {
		return Err(OutputDecodeError::TrailingBytes {
			remaining: decoder.remaining(),
		});
	}
	Ok(Some(value))
}

pub(crate) fn artifact_hydrators<O: OutputValue>(
	value: &O::Resolved,
) -> Option<Vec<ArtifactHydrator>> {
	let codec = output_codec::<O>()?;
	let mut artifacts = Vec::new();
	(codec.artifacts)(value, &mut artifacts);
	Some(artifacts)
}

#[derive(Default)]
struct Encoder {
	bytes: Vec<u8>,
}

impl Encoder {
	fn write(&mut self, bytes: &[u8]) {
		self.bytes.extend_from_slice(bytes);
	}

	fn write_len(&mut self, length: usize) {
		let length = u64::try_from(length).expect("compiler output length cannot exceed u64::MAX");
		self.write(&length.to_le_bytes());
	}
}

struct Decoder<'a> {
	bytes: &'a [u8],
	offset: usize,
}

impl<'a> Decoder<'a> {
	fn new(bytes: &'a [u8]) -> Self {
		Self { bytes, offset: 0 }
	}

	fn remaining(&self) -> usize {
		self.bytes.len() - self.offset
	}

	fn read_byte(&mut self) -> Result<u8, OutputDecodeError> {
		Ok(self.read_exact(1)?[0])
	}

	fn read_len(&mut self) -> Result<usize, OutputDecodeError> {
		let mut bytes = [0; 8];
		bytes.copy_from_slice(self.read_exact(8)?);
		let length = u64::from_le_bytes(bytes);
		usize::try_from(length).map_err(|_| OutputDecodeError::LengthOverflow(length))
	}

	fn read_exact(&mut self, length: usize) -> Result<&'a [u8], OutputDecodeError> {
		let remaining = self.remaining();
		if remaining < length {
			return Err(OutputDecodeError::UnexpectedEnd {
				offset: self.offset,
				needed: length,
				remaining,
			});
		}
		let start = self.offset;
		self.offset += length;
		Ok(&self.bytes[start..self.offset])
	}
}

/// Structural or leaf-codec failure while decoding one durable output.
#[derive(Debug, Error)]
pub(crate) enum OutputDecodeError {
	/// The payload ended before the selected output shape was complete.
	#[error(
		"output payload ended at byte {offset}: needed {needed} bytes but only {remaining} remain"
	)]
	UnexpectedEnd {
		/// Byte offset at which decoding stopped.
		offset: usize,
		/// Bytes required by the selected value.
		needed: usize,
		/// Bytes still available.
		remaining: usize,
	},
	/// A collection length cannot be represented by this process.
	#[error("output collection length {0} exceeds this process's addressable size")]
	LengthOverflow(u64),
	/// An optional value used a tag outside its canonical zero-or-one encoding.
	#[error("output option tag must be 0 or 1, found {0}")]
	InvalidOptionTag(u8),
	/// A set member was duplicated or followed a member with a greater identity.
	#[error(
		"output set member {index} is not in strict canonical identity order \
		 ({previous} then {current})"
	)]
	NonCanonicalSet {
		/// Index of the invalid member.
		index: usize,
		/// Identity of the preceding member.
		previous: ValueId,
		/// Identity of the invalid member.
		current: ValueId,
	},
	/// One persistable inline leaf rejected its bytes.
	#[error("output value using codec {codec} failed to decode: {source}")]
	Value {
		/// Codec which rejected the bytes.
		codec: CodecId,
		/// Preserved concrete value decode error.
		#[source]
		source: BoxError,
	},
	/// The selected output shape completed before the payload ended.
	#[error("output payload has {remaining} trailing bytes")]
	TrailingBytes {
		/// Unconsumed payload width.
		remaining: usize,
	},
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::{decode_output, encode_output, ArtifactOutput, OutputDecodeError};
	use crate::{
		Artifact, CodecId, CompositeOutput, ContentId, Durable, Entity, EntityId, InlineOutput, Many,
		OutputMaterializer, OutputPersistence, OutputValue, PersistableValue, ResolveError, SchemaId,
		Set, ShapeId, Transient, ValueDecodeError, ValueId, ValueIdentity,
	};

	#[derive(Clone)]
	struct Syntax(Arc<str>);

	impl ValueIdentity for Syntax {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Syntax {
		type Persistence = Transient;

		const SCHEMA_ID: SchemaId = SchemaId::new([51; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl OutputValue for Syntax {
		type Persistence = ArtifactOutput;

		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;

		fn materialize(
			self,
			materializer: &mut OutputMaterializer<'_>,
		) -> Result<Self::Resolved, ResolveError> {
			materializer.artifact(self)
		}
	}

	#[derive(Clone)]
	struct Hir(Arc<str>);

	impl ValueIdentity for Hir {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for Hir {
		type Persistence = Durable;

		const SCHEMA_ID: SchemaId = SchemaId::new([52; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(self.0.as_bytes())
		}
	}

	impl PersistableValue for Hir {
		const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/test/output-hir", 1);

		type DecodeError = std::string::FromUtf8Error;

		fn encode(&self) -> Vec<u8> {
			self.0.as_bytes().to_vec()
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			String::from_utf8(bytes.to_vec()).map(|value| Self(value.into()))
		}
	}

	impl OutputValue for Hir {
		type Persistence = ArtifactOutput;

		const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);
		type Resolved = Entity<Self>;

		fn materialize(
			self,
			materializer: &mut OutputMaterializer<'_>,
		) -> Result<Self::Resolved, ResolveError> {
			materializer.artifact(self)
		}
	}

	fn round_trip<O>(value: O::Resolved) -> (CodecId, Arc<[u8]>)
	where
		O: OutputValue,
		O::Resolved: std::fmt::Debug + Eq,
	{
		let (codec, bytes) = encode_output::<O>(&value).expect("output should be durable");
		assert_eq!(
			decode_output::<O>(codec, &bytes)
				.expect("output should decode")
				.expect("codec should match"),
			value,
		);
		(codec, bytes)
	}

	#[test]
	fn scalar_artifact_and_composite_outputs_round_trip() {
		round_trip::<u32>(42);
		round_trip::<Hir>(Entity::new(EntityId::new([3; 32])));
		round_trip::<(u32, Option<Arc<str>>, Many<i16>, Set<u8>)>((
			7,
			Some(Arc::from("name")),
			Many::new(vec![-1, 2, -3]),
			Set::new(vec![3, 1, 3]),
		));
	}

	#[test]
	fn transient_leaves_make_the_complete_output_transient() {
		assert!(encode_output::<Syntax>(&Entity::new(EntityId::new([4; 32]))).is_none());
		assert!(encode_output::<(u32, Syntax)>(&(7, Entity::new(EntityId::new([5; 32])))).is_none());
		assert!(<ArtifactOutput as OutputPersistence<Syntax>>::codec_id().is_none());
	}

	#[test]
	fn codec_identity_is_deterministic_and_shape_scoped() {
		let (first, first_bytes) = round_trip::<Many<u32>>(Many::new(vec![1, 2]));
		let (again, again_bytes) = round_trip::<Many<u32>>(Many::new(vec![1, 2]));
		let (other, _) = round_trip::<Set<u32>>(Set::new(vec![1, 2]));

		assert_eq!(first, again);
		assert_eq!(first_bytes, again_bytes);
		assert_ne!(first, other);
		assert_eq!(
			<InlineOutput as OutputPersistence<u32>>::codec_id(),
			Some(CodecId::output(
				<u32 as OutputValue>::SHAPE_ID,
				&[<u32 as PersistableValue>::CODEC_ID],
			)),
		);
		assert_eq!(
			<ArtifactOutput as OutputPersistence<Hir>>::codec_id(),
			Some(CodecId::output(
				<Hir as OutputValue>::SHAPE_ID,
				&[<Hir as PersistableValue>::CODEC_ID],
			)),
		);
		assert!(<CompositeOutput as OutputPersistence<Many<u32>>>::codec_id().is_some());
	}

	#[test]
	fn a_codec_mismatch_is_a_cache_miss() {
		let (_, bytes) = round_trip::<u32>(42);
		assert_eq!(
			decode_output::<u32>(CodecId::new([9; 32]), &bytes)
				.expect("mismatched codec should not be malformed"),
			None,
		);
	}

	#[test]
	fn structural_decoder_rejects_invalid_tags_truncation_and_trailing_bytes() {
		let codec = <CompositeOutput as OutputPersistence<Option<u8>>>::codec_id()
			.expect("optional scalar should be durable");
		assert!(matches!(
			decode_output::<Option<u8>>(codec, &[2]),
			Err(OutputDecodeError::InvalidOptionTag(2)),
		));

		let codec =
			<InlineOutput as OutputPersistence<u32>>::codec_id().expect("u32 should be durable");
		assert!(matches!(
			decode_output::<u32>(codec, &[4, 0, 0]),
			Err(OutputDecodeError::UnexpectedEnd { .. }),
		));

		let (_, bytes) = round_trip::<u8>(1);
		let mut bytes = bytes.to_vec();
		bytes.push(0);
		let codec = <InlineOutput as OutputPersistence<u8>>::codec_id().expect("u8 should be durable");
		assert!(matches!(
			decode_output::<u8>(codec, &bytes),
			Err(OutputDecodeError::TrailingBytes { remaining: 1 }),
		));
	}

	#[test]
	fn leaf_decoder_preserves_its_concrete_error() {
		let codec =
			<InlineOutput as OutputPersistence<u32>>::codec_id().expect("u32 should be durable");
		let mut bytes = 3_u64.to_le_bytes().to_vec();
		bytes.extend_from_slice(&[1, 2, 3]);

		let error = decode_output::<u32>(codec, &bytes).expect_err("u32 width should be canonical");
		let OutputDecodeError::Value {
			codec: used,
			source,
		} = error
		else {
			panic!("expected a leaf-codec error");
		};
		assert_eq!(used, <u32 as PersistableValue>::CODEC_ID);
		assert!(matches!(
			source.downcast_ref::<ValueDecodeError>(),
			Some(ValueDecodeError::InvalidLength {
				expected: 4,
				actual: 3,
				..
			}),
		));
	}

	#[test]
	fn set_decoder_rejects_non_canonical_membership() {
		let mut descending = [1_u8, 2];
		descending.sort_by_key(ValueIdentity::value_id);
		descending.reverse();
		let (_, bytes) =
			encode_output::<Many<u8>>(&Many::new(descending)).expect("ordered scalars should be durable");
		let codec =
			<CompositeOutput as OutputPersistence<Set<u8>>>::codec_id().expect("set should be durable");
		assert!(matches!(
			decode_output::<Set<u8>>(codec, &bytes),
			Err(OutputDecodeError::NonCanonicalSet { index: 1, .. }),
		));

		let (_, bytes) =
			encode_output::<Many<u8>>(&Many::new(vec![1, 1])).expect("ordered scalars should be durable");
		assert!(matches!(
			decode_output::<Set<u8>>(codec, &bytes),
			Err(OutputDecodeError::NonCanonicalSet { index: 1, .. }),
		));
	}
}
