#![allow(
	dead_code,
	reason = "memo decoding is retained for the later durable candidate-loading checkpoint"
)]

use std::cmp::Ordering;
use std::sync::Arc;

use thiserror::Error;

use crate::{
	CodecId, ContentId, DependencyGeneration, EntityId, ImplementationId, InvocationId,
	ObservationEpoch, QueryId, RevisionSequence, SchemaId, ServiceId, ValueId,
};

const MAGIC: &[u8; 8] = b"PULSMEMO";
const VERSION: u32 = 1;
const IDENTITY_WIDTH: usize = 32;
const MIN_DEPENDENCY_WIDTH: usize = 1 + IDENTITY_WIDTH * 2;
const ARTIFACT_WIDTH: usize = IDENTITY_WIDTH * 3;

/// One dependency observation retained by a durable resolution memo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DurableDependency {
	Entity {
		schema: SchemaId,
		entity: EntityId,
		content: ContentId,
	},
	Invocation {
		invocation: InvocationId,
		output: ValueId,
	},
	Service {
		service: ServiceId,
		key: ValueId,
		generation: DependencyGeneration,
	},
}

/// One revision-local entity binding reconstructed by a durable memo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ArtifactBinding {
	pub(crate) schema: SchemaId,
	pub(crate) entity: EntityId,
	pub(crate) content: ContentId,
}

/// Private, self-describing durable representation of one successful invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DurableMemo {
	pub(crate) invocation: InvocationId,
	pub(crate) query: QueryId,
	pub(crate) implementation: ImplementationId,
	pub(crate) input: ValueId,
	pub(crate) output_codec: CodecId,
	pub(crate) output_identity: ValueId,
	pub(crate) dependencies: Arc<[DurableDependency]>,
	pub(crate) artifacts: Arc<[ArtifactBinding]>,
	pub(crate) output: Arc<[u8]>,
}

/// Failure while constructing canonical memo bytes from framework-owned state.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub(crate) enum MemoEncodeError {
	#[error("memo invocation identity is {declared}, but its query and input identify {actual}")]
	InvocationIdentityMismatch {
		declared: InvocationId,
		actual: InvocationId,
	},
	#[error("memo dependencies {first} and {duplicate} name the same logical dependency")]
	DuplicateDependency { first: usize, duplicate: usize },
	#[error("memo artifact bindings {first} and {duplicate} name the same logical entity")]
	DuplicateArtifact { first: usize, duplicate: usize },
	#[error("memo {section} length {length} exceeds the canonical u64 representation")]
	LengthOverflow {
		section: &'static str,
		length: usize,
	},
}

/// Structural, canonical, or internal-identity failure in durable memo bytes.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub(crate) enum MemoDecodeError {
	#[error(
		"memo payload ended at byte {offset}: needed {needed} bytes but only {remaining} remain"
	)]
	UnexpectedEnd {
		offset: usize,
		needed: usize,
		remaining: usize,
	},
	#[error("memo payload has invalid magic bytes")]
	InvalidMagic,
	#[error("memo payload uses unsupported format version {0}")]
	UnsupportedVersion(u32),
	#[error("memo {section} length {length} exceeds this process's addressable size")]
	LengthOverflow { section: &'static str, length: u64 },
	#[error("memo {section} count {count} cannot fit in the remaining {remaining} payload bytes")]
	CountExceedsPayload {
		section: &'static str,
		count: usize,
		remaining: usize,
	},
	#[error("memo dependency {index} uses unknown tag {tag}")]
	InvalidDependencyTag { index: usize, tag: u8 },
	#[error("memo dependency {index} is not in strict canonical logical-key order")]
	NonCanonicalDependency { index: usize },
	#[error("memo artifact binding {index} is not in strict canonical logical-key order")]
	NonCanonicalArtifact { index: usize },
	#[error("memo invocation identity is {declared}, but its query and input identify {actual}")]
	InvocationIdentityMismatch {
		declared: InvocationId,
		actual: InvocationId,
	},
	#[error("memo payload has {remaining} trailing bytes")]
	TrailingBytes { remaining: usize },
}

pub(crate) fn encode_memo(memo: &DurableMemo) -> Result<Arc<[u8]>, MemoEncodeError> {
	let actual = InvocationId::of(memo.query, memo.input);
	if memo.invocation != actual {
		return Err(MemoEncodeError::InvocationIdentityMismatch {
			declared: memo.invocation,
			actual,
		});
	}

	let mut dependencies = memo.dependencies.to_vec();
	dependencies.sort_by(dependency_key_cmp);
	for (index, pair) in dependencies.windows(2).enumerate() {
		if dependency_key_cmp(&pair[0], &pair[1]) == Ordering::Equal {
			return Err(MemoEncodeError::DuplicateDependency {
				first: index,
				duplicate: index + 1,
			});
		}
	}

	let mut artifacts = memo.artifacts.to_vec();
	artifacts.sort_by(artifact_key_cmp);
	for (index, pair) in artifacts.windows(2).enumerate() {
		if artifact_key_cmp(&pair[0], &pair[1]) == Ordering::Equal {
			return Err(MemoEncodeError::DuplicateArtifact {
				first: index,
				duplicate: index + 1,
			});
		}
	}

	let mut encoder = Encoder::default();
	encoder.write(MAGIC);
	encoder.write_u32(VERSION);
	encoder.write(memo.invocation.as_bytes());
	encoder.write(memo.query.as_bytes());
	encoder.write(memo.implementation.as_bytes());
	encoder.write(memo.input.as_bytes());
	encoder.write(memo.output_codec.as_bytes());
	encoder.write(memo.output_identity.as_bytes());
	encoder.write_len("dependency", dependencies.len())?;
	for dependency in dependencies {
		encode_dependency(&mut encoder, dependency);
	}
	encoder.write_len("artifact", artifacts.len())?;
	for artifact in artifacts {
		encoder.write(artifact.schema.as_bytes());
		encoder.write(artifact.entity.as_bytes());
		encoder.write(artifact.content.as_bytes());
	}
	encoder.write_len("output", memo.output.len())?;
	encoder.write(&memo.output);
	Ok(encoder.bytes.into())
}

pub(crate) fn decode_memo(bytes: &[u8]) -> Result<DurableMemo, MemoDecodeError> {
	let mut decoder = Decoder::new(bytes);
	if decoder.read_exact(MAGIC.len())? != MAGIC {
		return Err(MemoDecodeError::InvalidMagic);
	}
	let version = decoder.read_u32()?;
	if version != VERSION {
		return Err(MemoDecodeError::UnsupportedVersion(version));
	}

	let invocation = decoder.read_identity(InvocationId::new)?;
	let query = decoder.read_identity(QueryId::new)?;
	let implementation = decoder.read_identity(ImplementationId::new)?;
	let input = decoder.read_identity(ValueId::new)?;
	let output_codec = decoder.read_identity(CodecId::new)?;
	let output_identity = decoder.read_identity(ValueId::new)?;

	let dependency_count = decoder.read_count("dependency", MIN_DEPENDENCY_WIDTH)?;
	let mut dependencies = Vec::new();
	for index in 0..dependency_count {
		let dependency = decode_dependency(&mut decoder, index)?;
		if let Some(previous) = dependencies.last()
			&& dependency_key_cmp(previous, &dependency) != Ordering::Less
		{
			return Err(MemoDecodeError::NonCanonicalDependency { index });
		}
		dependencies.push(dependency);
	}

	let artifact_count = decoder.read_count("artifact", ARTIFACT_WIDTH)?;
	let mut artifacts = Vec::new();
	for index in 0..artifact_count {
		let artifact = ArtifactBinding {
			schema: decoder.read_identity(SchemaId::new)?,
			entity: decoder.read_identity(EntityId::new)?,
			content: decoder.read_identity(ContentId::new)?,
		};
		if let Some(previous) = artifacts.last()
			&& artifact_key_cmp(previous, &artifact) != Ordering::Less
		{
			return Err(MemoDecodeError::NonCanonicalArtifact { index });
		}
		artifacts.push(artifact);
	}

	let output_length = decoder.read_len("output")?;
	let output: Arc<[u8]> = decoder.read_exact(output_length)?.into();
	if decoder.remaining() != 0 {
		return Err(MemoDecodeError::TrailingBytes {
			remaining: decoder.remaining(),
		});
	}

	let actual = InvocationId::of(query, input);
	if invocation != actual {
		return Err(MemoDecodeError::InvocationIdentityMismatch {
			declared: invocation,
			actual,
		});
	}

	Ok(DurableMemo {
		invocation,
		query,
		implementation,
		input,
		output_codec,
		output_identity,
		dependencies: dependencies.into(),
		artifacts: artifacts.into(),
		output,
	})
}

fn encode_dependency(encoder: &mut Encoder, dependency: DurableDependency) {
	match dependency {
		DurableDependency::Entity {
			schema,
			entity,
			content,
		} => {
			encoder.write_byte(0);
			encoder.write(schema.as_bytes());
			encoder.write(entity.as_bytes());
			encoder.write(content.as_bytes());
		}
		DurableDependency::Invocation { invocation, output } => {
			encoder.write_byte(1);
			encoder.write(invocation.as_bytes());
			encoder.write(output.as_bytes());
		}
		DurableDependency::Service {
			service,
			key,
			generation,
		} => {
			encoder.write_byte(2);
			encoder.write(service.as_bytes());
			encoder.write(key.as_bytes());
			encoder.write(generation.epoch().as_bytes());
			encoder.write_u64(generation.revision().get());
		}
	}
}

fn decode_dependency(
	decoder: &mut Decoder<'_>,
	index: usize,
) -> Result<DurableDependency, MemoDecodeError> {
	match decoder.read_byte()? {
		0 => Ok(DurableDependency::Entity {
			schema: decoder.read_identity(SchemaId::new)?,
			entity: decoder.read_identity(EntityId::new)?,
			content: decoder.read_identity(ContentId::new)?,
		}),
		1 => Ok(DurableDependency::Invocation {
			invocation: decoder.read_identity(InvocationId::new)?,
			output: decoder.read_identity(ValueId::new)?,
		}),
		2 => Ok(DurableDependency::Service {
			service: decoder.read_identity(ServiceId::new)?,
			key: decoder.read_identity(ValueId::new)?,
			generation: DependencyGeneration::new(
				decoder.read_identity(ObservationEpoch::new)?,
				RevisionSequence::new(decoder.read_u64()?),
			),
		}),
		tag => Err(MemoDecodeError::InvalidDependencyTag { index, tag }),
	}
}

fn dependency_key_cmp(left: &DurableDependency, right: &DurableDependency) -> Ordering {
	match (left, right) {
		(
			DurableDependency::Entity {
				schema: left_schema,
				entity: left_entity,
				..
			},
			DurableDependency::Entity {
				schema: right_schema,
				entity: right_entity,
				..
			},
		) => (left_schema, left_entity).cmp(&(right_schema, right_entity)),
		(DurableDependency::Entity { .. }, _) => Ordering::Less,
		(_, DurableDependency::Entity { .. }) => Ordering::Greater,
		(
			DurableDependency::Invocation {
				invocation: left, ..
			},
			DurableDependency::Invocation {
				invocation: right, ..
			},
		) => left.cmp(right),
		(DurableDependency::Invocation { .. }, _) => Ordering::Less,
		(_, DurableDependency::Invocation { .. }) => Ordering::Greater,
		(
			DurableDependency::Service {
				service: left_service,
				key: left_key,
				..
			},
			DurableDependency::Service {
				service: right_service,
				key: right_key,
				..
			},
		) => (left_service, left_key).cmp(&(right_service, right_key)),
	}
}

fn artifact_key_cmp(left: &ArtifactBinding, right: &ArtifactBinding) -> Ordering {
	(&left.schema, &left.entity).cmp(&(&right.schema, &right.entity))
}

#[derive(Default)]
struct Encoder {
	bytes: Vec<u8>,
}

impl Encoder {
	fn write(&mut self, bytes: &[u8]) {
		self.bytes.extend_from_slice(bytes);
	}

	fn write_byte(&mut self, byte: u8) {
		self.bytes.push(byte);
	}

	fn write_u32(&mut self, value: u32) {
		self.write(&value.to_le_bytes());
	}

	fn write_u64(&mut self, value: u64) {
		self.write(&value.to_le_bytes());
	}

	fn write_len(&mut self, section: &'static str, length: usize) -> Result<(), MemoEncodeError> {
		let length =
			u64::try_from(length).map_err(|_| MemoEncodeError::LengthOverflow { section, length })?;
		self.write_u64(length);
		Ok(())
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

	fn read_byte(&mut self) -> Result<u8, MemoDecodeError> {
		Ok(self.read_exact(1)?[0])
	}

	fn read_u32(&mut self) -> Result<u32, MemoDecodeError> {
		let mut bytes = [0; 4];
		bytes.copy_from_slice(self.read_exact(4)?);
		Ok(u32::from_le_bytes(bytes))
	}

	fn read_u64(&mut self) -> Result<u64, MemoDecodeError> {
		let mut bytes = [0; 8];
		bytes.copy_from_slice(self.read_exact(8)?);
		Ok(u64::from_le_bytes(bytes))
	}

	fn read_len(&mut self, section: &'static str) -> Result<usize, MemoDecodeError> {
		let length = self.read_u64()?;
		usize::try_from(length).map_err(|_| MemoDecodeError::LengthOverflow { section, length })
	}

	fn read_count(
		&mut self,
		section: &'static str,
		minimum_width: usize,
	) -> Result<usize, MemoDecodeError> {
		let count = self.read_len(section)?;
		if count > self.remaining() / minimum_width {
			return Err(MemoDecodeError::CountExceedsPayload {
				section,
				count,
				remaining: self.remaining(),
			});
		}
		Ok(count)
	}

	fn read_identity<T>(
		&mut self,
		constructor: fn([u8; IDENTITY_WIDTH]) -> T,
	) -> Result<T, MemoDecodeError> {
		let mut bytes = [0; IDENTITY_WIDTH];
		bytes.copy_from_slice(self.read_exact(IDENTITY_WIDTH)?);
		Ok(constructor(bytes))
	}

	fn read_exact(&mut self, length: usize) -> Result<&'a [u8], MemoDecodeError> {
		let remaining = self.remaining();
		if remaining < length {
			return Err(MemoDecodeError::UnexpectedEnd {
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

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::{
		decode_memo, encode_memo, ArtifactBinding, DurableDependency, DurableMemo, MemoDecodeError,
		MemoEncodeError, MAGIC,
	};
	use crate::{
		CodecId, ContentId, DependencyGeneration, EntityId, ImplementationId, InvocationId,
		ObservationEpoch, QueryId, RevisionSequence, SchemaId, ServiceId, ValueId,
	};

	const PREFIX_WIDTH: usize = 8 + 4 + 32 * 6;
	const DEPENDENCY_COUNT_OFFSET: usize = PREFIX_WIDTH;
	const DEPENDENCY_START: usize = DEPENDENCY_COUNT_OFFSET + 8;

	fn id<T>(byte: u8, constructor: fn([u8; 32]) -> T) -> T {
		constructor([byte; 32])
	}

	fn memo() -> DurableMemo {
		let query = id(1, QueryId::new);
		let input = id(2, ValueId::new);
		DurableMemo {
			invocation: InvocationId::of(query, input),
			query,
			implementation: id(3, ImplementationId::new),
			input,
			output_codec: id(4, CodecId::new),
			output_identity: id(5, ValueId::new),
			dependencies: Arc::from([
				DurableDependency::Service {
					service: id(12, ServiceId::new),
					key: id(13, ValueId::new),
					generation: DependencyGeneration::new(
						id(14, ObservationEpoch::new),
						RevisionSequence::new(15),
					),
				},
				DurableDependency::Entity {
					schema: id(6, SchemaId::new),
					entity: id(7, EntityId::new),
					content: id(8, ContentId::new),
				},
				DurableDependency::Invocation {
					invocation: id(9, InvocationId::new),
					output: id(10, ValueId::new),
				},
			]),
			artifacts: Arc::from([
				ArtifactBinding {
					schema: id(20, SchemaId::new),
					entity: id(22, EntityId::new),
					content: id(24, ContentId::new),
				},
				ArtifactBinding {
					schema: id(19, SchemaId::new),
					entity: id(21, EntityId::new),
					content: id(23, ContentId::new),
				},
			]),
			output: Arc::from(&b"encoded output"[..]),
		}
	}

	#[test]
	fn canonical_memo_round_trips_and_is_independent_of_input_order() {
		let first = memo();
		let first_bytes = encode_memo(&first).expect("memo should encode");
		assert_eq!(&first_bytes[..MAGIC.len()], MAGIC);

		let mut reordered = first.clone();
		reordered.dependencies = first.dependencies.iter().rev().copied().collect();
		reordered.artifacts = first.artifacts.iter().rev().copied().collect();
		let reordered_bytes = encode_memo(&reordered).expect("reordered memo should encode");

		assert_eq!(first_bytes, reordered_bytes);
		let decoded = decode_memo(&first_bytes).expect("canonical memo should decode");
		assert_eq!(
			encode_memo(&decoded).expect("decoded memo should encode"),
			first_bytes
		);
		assert_eq!(decoded.dependencies[0], first.dependencies[1]);
		assert_eq!(decoded.artifacts[0], first.artifacts[1]);
		assert_eq!(decoded.output.as_ref(), b"encoded output");
	}

	#[test]
	fn encoder_rejects_internal_identity_and_logical_key_conflicts() {
		let mut inconsistent = memo();
		inconsistent.invocation = id(99, InvocationId::new);
		assert!(matches!(
			encode_memo(&inconsistent),
			Err(MemoEncodeError::InvocationIdentityMismatch { .. }),
		));

		let mut duplicate_dependency = memo();
		duplicate_dependency.dependencies = Arc::from([
			DurableDependency::Invocation {
				invocation: id(9, InvocationId::new),
				output: id(10, ValueId::new),
			},
			DurableDependency::Invocation {
				invocation: id(9, InvocationId::new),
				output: id(11, ValueId::new),
			},
		]);
		assert_eq!(
			encode_memo(&duplicate_dependency),
			Err(MemoEncodeError::DuplicateDependency {
				first: 0,
				duplicate: 1,
			}),
		);

		let mut duplicate_artifact = memo();
		duplicate_artifact.artifacts = Arc::from([
			ArtifactBinding {
				schema: id(19, SchemaId::new),
				entity: id(21, EntityId::new),
				content: id(23, ContentId::new),
			},
			ArtifactBinding {
				schema: id(19, SchemaId::new),
				entity: id(21, EntityId::new),
				content: id(24, ContentId::new),
			},
		]);
		assert_eq!(
			encode_memo(&duplicate_artifact),
			Err(MemoEncodeError::DuplicateArtifact {
				first: 0,
				duplicate: 1,
			}),
		);
	}

	#[test]
	fn decoder_rejects_magic_version_truncation_and_trailing_bytes() {
		let bytes = encode_memo(&memo()).expect("memo should encode");

		let mut invalid_magic = bytes.to_vec();
		invalid_magic[0] ^= 0xff;
		assert_eq!(
			decode_memo(&invalid_magic),
			Err(MemoDecodeError::InvalidMagic)
		);

		let mut unsupported = bytes.to_vec();
		unsupported[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&2_u32.to_le_bytes());
		assert_eq!(
			decode_memo(&unsupported),
			Err(MemoDecodeError::UnsupportedVersion(2)),
		);

		assert!(matches!(
			decode_memo(&bytes[..bytes.len() - 1]),
			Err(MemoDecodeError::UnexpectedEnd { .. }),
		));

		let mut trailing = bytes.to_vec();
		trailing.push(0);
		assert_eq!(
			decode_memo(&trailing),
			Err(MemoDecodeError::TrailingBytes { remaining: 1 }),
		);
	}

	#[test]
	fn decoder_rejects_inconsistent_invocation_identity() {
		let mut bytes = encode_memo(&memo()).expect("memo should encode").to_vec();
		bytes[8 + 4] ^= 0xff;

		assert!(matches!(
			decode_memo(&bytes),
			Err(MemoDecodeError::InvocationIdentityMismatch { .. }),
		));
	}

	#[test]
	fn decoder_rejects_unknown_dependency_tags_and_impossible_counts() {
		let bytes = encode_memo(&memo()).expect("memo should encode");
		let mut invalid_tag = bytes.to_vec();
		invalid_tag[DEPENDENCY_START] = 0xff;
		assert_eq!(
			decode_memo(&invalid_tag),
			Err(MemoDecodeError::InvalidDependencyTag {
				index: 0,
				tag: 0xff,
			}),
		);

		let mut impossible_count = bytes.to_vec();
		impossible_count[DEPENDENCY_COUNT_OFFSET..DEPENDENCY_START]
			.copy_from_slice(&u64::MAX.to_le_bytes());
		assert!(matches!(
			decode_memo(&impossible_count),
			Err(MemoDecodeError::CountExceedsPayload {
				section: "dependency",
				..
			}),
		));
	}

	#[test]
	fn decoder_requires_canonical_dependency_order() {
		let mut candidate = memo();
		candidate.dependencies = Arc::from([
			DurableDependency::Entity {
				schema: id(6, SchemaId::new),
				entity: id(7, EntityId::new),
				content: id(8, ContentId::new),
			},
			DurableDependency::Entity {
				schema: id(16, SchemaId::new),
				entity: id(17, EntityId::new),
				content: id(18, ContentId::new),
			},
		]);
		candidate.artifacts = Arc::from([]);
		let mut bytes = encode_memo(&candidate)
			.expect("memo should encode")
			.to_vec();
		let dependency_width = 1 + 32 * 3;
		let second = DEPENDENCY_START + dependency_width;
		for offset in 0..dependency_width {
			bytes.swap(DEPENDENCY_START + offset, second + offset);
		}

		assert_eq!(
			decode_memo(&bytes),
			Err(MemoDecodeError::NonCanonicalDependency { index: 1 }),
		);
	}

	#[test]
	fn decoder_requires_canonical_artifact_order() {
		let mut candidate = memo();
		candidate.dependencies = Arc::from([]);
		let mut bytes = encode_memo(&candidate)
			.expect("memo should encode")
			.to_vec();
		let artifact_count_offset = DEPENDENCY_START;
		let artifact_start = artifact_count_offset + 8;
		let second = artifact_start + 32 * 3;
		for offset in 0..32 * 3 {
			bytes.swap(artifact_start + offset, second + offset);
		}

		assert_eq!(
			decode_memo(&bytes),
			Err(MemoDecodeError::NonCanonicalArtifact { index: 1 }),
		);
	}
}
