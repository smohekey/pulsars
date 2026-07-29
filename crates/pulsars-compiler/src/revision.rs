use std::any::{type_name, TypeId};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use thiserror::Error;

use crate::execution::{ErasedValue, ExecutionState, ResolutionMemoCache};
use crate::records::decode_service_state_record;
use crate::{
	CodecId, DependencyGeneration, EncodedRecord, ObservationEpoch, PersistableValue, RecordKey,
	RevisionId, RevisionSequence, Service, ServiceId, StorageCorruption, StorageError, ValueId,
	ValueIdentity,
};

#[derive(Clone)]
pub(crate) struct ErasedServiceState {
	pub(crate) service_id: ServiceId,
	pub(crate) codec_id: CodecId,
	pub(crate) value_id: ValueId,
	pub(crate) encoded: Arc<[u8]>,
	pub(crate) value: Arc<ErasedValue>,
	pub(crate) service_type: TypeId,
	pub(crate) state_type: TypeId,
	pub(crate) type_name: &'static str,
}

impl ErasedServiceState {
	pub(crate) fn new<S: Service>(state: S::State) -> Self {
		Self {
			service_id: S::SERVICE_ID,
			codec_id: S::State::CODEC_ID,
			value_id: state.value_id(),
			encoded: state.encode().into(),
			value: Arc::new(state),
			service_type: TypeId::of::<S>(),
			state_type: TypeId::of::<S::State>(),
			type_name: type_name::<S::State>(),
		}
	}

	pub(crate) fn typed<S: Service>(&self) -> Option<Arc<S::State>> {
		self.value.clone().downcast().ok()
	}

	pub(crate) fn record(&self) -> EncodedRecord {
		EncodedRecord::new(
			RecordKey::ServiceState {
				service: self.service_id,
				codec: self.codec_id,
				value: self.value_id,
			},
			self.encoded.clone(),
		)
	}
}

#[derive(Clone, Copy)]
pub(crate) struct ErasedServiceStateCodec {
	service_id: ServiceId,
	codec_id: CodecId,
	service_name: &'static str,
	decode: fn(ValueId, &[u8]) -> Result<ErasedServiceState, StorageError>,
}

impl ErasedServiceStateCodec {
	pub(crate) fn new<S: Service>() -> Self {
		Self {
			service_id: S::SERVICE_ID,
			codec_id: S::State::CODEC_ID,
			service_name: type_name::<S>(),
			decode: |expected, bytes| {
				decode_service_state_record::<S>(expected, bytes).map(ErasedServiceState::new::<S>)
			},
		}
	}

	pub(crate) const fn service_id(self) -> ServiceId {
		self.service_id
	}

	pub(crate) const fn codec_id(self) -> CodecId {
		self.codec_id
	}

	pub(crate) const fn service_name(self) -> &'static str {
		self.service_name
	}

	pub(crate) fn decode(
		self,
		expected: ValueId,
		bytes: &[u8],
	) -> Result<ErasedServiceState, StorageError> {
		(self.decode)(expected, bytes)
	}
}

#[derive(Clone)]
struct ServiceRevision {
	state: ErasedServiceState,
	epoch: ObservationEpoch,
	generations: BTreeMap<ValueId, RevisionSequence>,
}

/// Staged semantic changes used to construct one successor revision.
#[derive(Default)]
pub(crate) struct RevisionDelta {
	pub(crate) states: HashMap<TypeId, ErasedServiceState>,
	invalidations: BTreeSet<(ServiceId, ValueId)>,
	resets: BTreeSet<ServiceId>,
}

impl RevisionDelta {
	pub(crate) fn is_empty(&self) -> bool {
		self.states.is_empty() && self.invalidations.is_empty() && self.resets.is_empty()
	}

	pub(crate) fn invalidate(&mut self, service: ServiceId, key: ValueId) {
		if !self.resets.contains(&service) {
			self.invalidations.insert((service, key));
		}
	}

	pub(crate) fn reset_observations(&mut self, service: ServiceId) {
		self.resets.insert(service);
		self
			.invalidations
			.retain(|(invalidated_service, _)| *invalidated_service != service);
	}
}

/// Failure while constructing a successor semantic revision.
#[derive(Debug, Error)]
pub(crate) enum RevisionBuildError {
	#[error("compiler revision sequence overflowed")]
	SequenceOverflow,

	#[error("service {0} is not registered in the base revision")]
	MissingService(ServiceId),

	#[error("service {service} state changed Rust type from `{existing}` to `{incoming}`")]
	StateTypeMismatch {
		service: ServiceId,
		existing: &'static str,
		incoming: &'static str,
	},
}

/// One immutable semantic snapshot and its lazily populated derived state.
pub(crate) struct Revision {
	id: RevisionId,
	sequence: RevisionSequence,
	#[allow(
		dead_code,
		reason = "the canonical manifest is consumed by the durable revision adapter"
	)]
	manifest: Arc<[u8]>,
	services: HashMap<TypeId, ServiceRevision>,
	service_types: HashMap<ServiceId, TypeId>,
	pub(crate) execution: ExecutionState,
}

impl Revision {
	pub(crate) fn initial(
		states: Vec<ErasedServiceState>,
		memo_cache: Arc<ResolutionMemoCache>,
	) -> Arc<Self> {
		let mut services = HashMap::new();
		let mut service_types = HashMap::new();
		for state in states {
			let service_type = state.service_type;
			service_types.insert(state.service_id, service_type);
			services.insert(
				service_type,
				ServiceRevision {
					epoch: ObservationEpoch::fresh(state.service_id),
					state,
					generations: BTreeMap::new(),
				},
			);
		}
		Arc::new(Self::from_parts(
			RevisionSequence::default(),
			services,
			service_types,
			ExecutionState::new(memo_cache),
		))
	}

	pub(crate) fn hydrate(
		manifest: RevisionManifest,
		states: HashMap<ServiceId, ErasedServiceState>,
		memo_cache: Arc<ResolutionMemoCache>,
	) -> Arc<Self> {
		let mut states = states;
		let mut services = HashMap::new();
		let mut service_types = HashMap::new();
		for service in manifest.services {
			let state = states
				.remove(&service.service)
				.expect("validated manifest has one hydrated state per service");
			let service_type = state.service_type;
			service_types.insert(service.service, service_type);
			services.insert(
				service_type,
				ServiceRevision {
					state,
					epoch: service.epoch,
					generations: service.generations.into_iter().collect(),
				},
			);
		}
		assert!(
			states.is_empty(),
			"validated manifest has no unreferenced hydrated service states",
		);
		Arc::new(Self::from_parts(
			manifest.sequence,
			services,
			service_types,
			ExecutionState::new(memo_cache),
		))
	}

	pub(crate) fn records(&self) -> Vec<EncodedRecord> {
		let mut records: Vec<_> = self
			.services
			.values()
			.map(|service| service.state.record())
			.collect();
		records.push(EncodedRecord::new(
			RecordKey::Revision(self.id),
			self.manifest.clone(),
		));
		records
	}

	pub(crate) fn id(&self) -> RevisionId {
		self.id
	}

	#[allow(
		dead_code,
		reason = "the publication sequence is consumed by mutation tests and durable adapters"
	)]
	pub(crate) fn sequence(&self) -> RevisionSequence {
		self.sequence
	}

	#[allow(
		dead_code,
		reason = "the canonical manifest is consumed by the durable revision adapter"
	)]
	pub(crate) fn manifest(&self) -> &[u8] {
		&self.manifest
	}

	pub(crate) fn state<S: Service>(&self) -> Option<Arc<S::State>> {
		self.services.get(&TypeId::of::<S>())?.state.typed::<S>()
	}

	pub(crate) fn state_entry<S: Service>(&self) -> Option<&ErasedServiceState> {
		self
			.services
			.get(&TypeId::of::<S>())
			.map(|state| &state.state)
	}

	pub(crate) fn generation<S: Service>(&self, key: ValueId) -> Option<DependencyGeneration> {
		self.generation_for(S::SERVICE_ID, key)
	}

	pub(crate) fn generation_for(
		&self,
		service: ServiceId,
		key: ValueId,
	) -> Option<DependencyGeneration> {
		let service_type = self.service_types.get(&service)?;
		let service = self.services.get(service_type)?;
		let revision = service.generations.get(&key).copied().unwrap_or_default();
		Some(DependencyGeneration::new(service.epoch, revision))
	}

	pub(crate) fn successor(
		&self,
		delta: RevisionDelta,
	) -> Result<Option<Arc<Self>>, RevisionBuildError> {
		if delta.is_empty() {
			return Ok(None);
		}

		let sequence = self
			.sequence
			.next()
			.ok_or(RevisionBuildError::SequenceOverflow)?;
		let mut services = self.services.clone();

		for (service_type, state) in delta.states {
			let existing = services
				.get_mut(&service_type)
				.ok_or(RevisionBuildError::MissingService(state.service_id))?;
			if existing.state.service_id != state.service_id {
				return Err(RevisionBuildError::MissingService(state.service_id));
			}
			if existing.state.state_type != state.state_type {
				return Err(RevisionBuildError::StateTypeMismatch {
					service: state.service_id,
					existing: existing.state.type_name,
					incoming: state.type_name,
				});
			}
			existing.state = state;
		}

		for service_id in delta.resets {
			let service_type = self
				.service_types
				.get(&service_id)
				.copied()
				.ok_or(RevisionBuildError::MissingService(service_id))?;
			let service = services
				.get_mut(&service_type)
				.expect("service identity and type maps remain aligned");
			service.epoch = ObservationEpoch::fresh(service_id);
			service.generations.clear();
		}

		for (service_id, key) in delta.invalidations {
			let service_type = self
				.service_types
				.get(&service_id)
				.copied()
				.ok_or(RevisionBuildError::MissingService(service_id))?;
			services
				.get_mut(&service_type)
				.expect("service identity and type maps remain aligned")
				.generations
				.insert(key, sequence);
		}

		Ok(Some(Arc::new(Self::from_parts(
			sequence,
			services,
			self.service_types.clone(),
			self.execution.successor(),
		))))
	}

	fn from_parts(
		sequence: RevisionSequence,
		services: HashMap<TypeId, ServiceRevision>,
		service_types: HashMap<ServiceId, TypeId>,
		execution: ExecutionState,
	) -> Self {
		let record = encode_revision_record(&RevisionManifest::from_services(sequence, &services));
		let RecordKey::Revision(id) = record.key() else {
			unreachable!("revision manifest encoder always produces a revision record");
		};
		let (_, manifest) = record.into_parts();
		Self {
			id,
			sequence,
			manifest,
			services,
			service_types,
			execution,
		}
	}
}

const MANIFEST_MAGIC: &[u8] = b"pulsars-compiler-revision-manifest";
const MANIFEST_VERSION: u64 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RevisionManifest {
	sequence: RevisionSequence,
	services: Vec<ManifestService>,
}

impl RevisionManifest {
	pub(crate) fn services(&self) -> &[ManifestService] {
		&self.services
	}

	fn from_services(
		sequence: RevisionSequence,
		services: &HashMap<TypeId, ServiceRevision>,
	) -> Self {
		let mut services: Vec<ManifestService> = services
			.values()
			.map(|service| ManifestService {
				service: service.state.service_id,
				state_codec: service.state.codec_id,
				state_value: service.state.value_id,
				epoch: service.epoch,
				generations: service
					.generations
					.iter()
					.map(|(key, generation)| (*key, *generation))
					.collect(),
			})
			.collect();
		services.sort_by_key(|service| service.service);
		Self { sequence, services }
	}

	fn encode(&self) -> Vec<u8> {
		let mut bytes = Vec::new();
		bytes.extend_from_slice(MANIFEST_MAGIC);
		bytes.extend_from_slice(&MANIFEST_VERSION.to_le_bytes());
		bytes.extend_from_slice(&self.sequence.get().to_le_bytes());
		write_len(&mut bytes, self.services.len());
		for service in &self.services {
			bytes.extend_from_slice(service.service.as_bytes());
			bytes.extend_from_slice(service.state_codec.as_bytes());
			bytes.extend_from_slice(service.state_value.as_bytes());
			bytes.extend_from_slice(service.epoch.as_bytes());
			write_len(&mut bytes, service.generations.len());
			for (key, generation) in &service.generations {
				bytes.extend_from_slice(key.as_bytes());
				bytes.extend_from_slice(&generation.get().to_le_bytes());
			}
		}
		bytes
	}

	fn decode(bytes: &[u8]) -> Result<Self, ManifestDecodeError> {
		let mut decoder = ManifestDecoder::new(bytes);
		if decoder.read_exact(MANIFEST_MAGIC.len())? != MANIFEST_MAGIC {
			return Err(ManifestDecodeError::InvalidMagic);
		}
		let version = decoder.read_u64()?;
		if version != MANIFEST_VERSION {
			return Err(ManifestDecodeError::UnsupportedVersion(version));
		}

		let sequence = RevisionSequence::new(decoder.read_u64()?);
		let service_count = decoder.read_len("service")?;
		let mut services = Vec::new();
		let mut previous_service = None;
		for index in 0..service_count {
			let service = ServiceId::new(decoder.read_identity()?);
			if let Some(previous) = previous_service
				&& previous >= service
			{
				return Err(ManifestDecodeError::NonCanonicalServiceOrder {
					index,
					previous,
					current: service,
				});
			}
			previous_service = Some(service);

			let state_codec = CodecId::new(decoder.read_identity()?);
			let state_value = ValueId::new(decoder.read_identity()?);
			let epoch = ObservationEpoch::new(decoder.read_identity()?);
			let generation_count = decoder.read_len("generation")?;
			let mut generations = Vec::new();
			let mut previous_key = None;
			for generation_index in 0..generation_count {
				let key = ValueId::new(decoder.read_identity()?);
				if let Some(previous) = previous_key
					&& previous >= key
				{
					return Err(ManifestDecodeError::NonCanonicalGenerationOrder {
						service,
						index: generation_index,
						previous,
						current: key,
					});
				}
				previous_key = Some(key);

				let generation = RevisionSequence::new(decoder.read_u64()?);
				if generation.get() == 0 || generation > sequence {
					return Err(ManifestDecodeError::InvalidGenerationSequence {
						service,
						key,
						generation,
						revision: sequence,
					});
				}
				generations.push((key, generation));
			}

			services.push(ManifestService {
				service,
				state_codec,
				state_value,
				epoch,
				generations,
			});
		}

		if decoder.remaining() != 0 {
			return Err(ManifestDecodeError::TrailingBytes {
				remaining: decoder.remaining(),
			});
		}
		Ok(Self { sequence, services })
	}
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ManifestService {
	pub(crate) service: ServiceId,
	pub(crate) state_codec: CodecId,
	pub(crate) state_value: ValueId,
	pub(crate) epoch: ObservationEpoch,
	generations: Vec<(ValueId, RevisionSequence)>,
}

pub(crate) fn encode_revision_record(manifest: &RevisionManifest) -> EncodedRecord {
	let bytes = manifest.encode();
	let id = RevisionId::of_manifest(&bytes);
	EncodedRecord::new(RecordKey::Revision(id), bytes)
}

pub(crate) fn decode_revision_record(
	expected: RevisionId,
	bytes: &[u8],
) -> Result<RevisionManifest, StorageError> {
	let key = RecordKey::Revision(expected);
	let manifest = RevisionManifest::decode(bytes).map_err(|source| {
		StorageError::corruption(StorageCorruption::Decode {
			key,
			source: Box::new(source),
		})
	})?;
	if manifest.encode().as_slice() != bytes {
		return Err(StorageError::corruption(
			StorageCorruption::NonCanonicalEncoding { key },
		));
	}
	let actual = RevisionId::of_manifest(bytes);
	if actual != expected {
		return Err(StorageError::corruption(
			StorageCorruption::RevisionIdentityMismatch { expected, actual },
		));
	}
	Ok(manifest)
}

fn write_len(bytes: &mut Vec<u8>, length: usize) {
	let length = u64::try_from(length).expect("revision manifest length cannot exceed u64::MAX");
	bytes.extend_from_slice(&length.to_le_bytes());
}

struct ManifestDecoder<'a> {
	bytes: &'a [u8],
	offset: usize,
}

impl<'a> ManifestDecoder<'a> {
	fn new(bytes: &'a [u8]) -> Self {
		Self { bytes, offset: 0 }
	}

	fn remaining(&self) -> usize {
		self.bytes.len() - self.offset
	}

	fn read_u64(&mut self) -> Result<u64, ManifestDecodeError> {
		let mut bytes = [0; 8];
		bytes.copy_from_slice(self.read_exact(8)?);
		Ok(u64::from_le_bytes(bytes))
	}

	fn read_len(&mut self, item: &'static str) -> Result<usize, ManifestDecodeError> {
		let length = self.read_u64()?;
		usize::try_from(length).map_err(|_| ManifestDecodeError::LengthOverflow { item, length })
	}

	fn read_identity(&mut self) -> Result<[u8; 32], ManifestDecodeError> {
		let mut bytes = [0; 32];
		bytes.copy_from_slice(self.read_exact(32)?);
		Ok(bytes)
	}

	fn read_exact(&mut self, length: usize) -> Result<&'a [u8], ManifestDecodeError> {
		let remaining = self.remaining();
		if remaining < length {
			return Err(ManifestDecodeError::UnexpectedEnd {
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

#[derive(Debug, Error)]
enum ManifestDecodeError {
	#[error(
		"revision manifest ended at byte {offset}: needed {needed} bytes but only {remaining} remain"
	)]
	UnexpectedEnd {
		offset: usize,
		needed: usize,
		remaining: usize,
	},
	#[error("revision manifest magic is invalid")]
	InvalidMagic,
	#[error("revision manifest version {0} is not supported")]
	UnsupportedVersion(u64),
	#[error("revision manifest {item} count {length} exceeds this process's addressable size")]
	LengthOverflow { item: &'static str, length: u64 },
	#[error(
		"revision manifest service {index} is not in strict identity order \
		 ({previous} then {current})"
	)]
	NonCanonicalServiceOrder {
		index: usize,
		previous: ServiceId,
		current: ServiceId,
	},
	#[error(
		"revision manifest generation {index} for service {service} is not in strict key order \
		 ({previous} then {current})"
	)]
	NonCanonicalGenerationOrder {
		service: ServiceId,
		index: usize,
		previous: ValueId,
		current: ValueId,
	},
	#[error(
		"revision manifest generation for service {service} key {key} is {generation:?}, \
		 outside revision {revision:?}"
	)]
	InvalidGenerationSequence {
		service: ServiceId,
		key: ValueId,
		generation: RevisionSequence,
		revision: RevisionSequence,
	},
	#[error("revision manifest has {remaining} trailing bytes")]
	TrailingBytes { remaining: usize },
}

#[cfg(test)]
mod tests {
	use super::{
		decode_revision_record, encode_revision_record, ManifestDecodeError, ManifestService,
		RevisionManifest, MANIFEST_MAGIC,
	};
	use crate::{
		CodecId, ObservationEpoch, RecordKey, RevisionId, RevisionSequence, ServiceId,
		StorageCorruption, ValueId,
	};

	fn sample_manifest() -> RevisionManifest {
		RevisionManifest {
			sequence: RevisionSequence::new(5),
			services: vec![ManifestService {
				service: ServiceId::new([0x11; 32]),
				state_codec: CodecId::new([0x22; 32]),
				state_value: ValueId::new([0x33; 32]),
				epoch: ObservationEpoch::new([0x44; 32]),
				generations: vec![
					(ValueId::new([0x55; 32]), RevisionSequence::new(2)),
					(ValueId::new([0x66; 32]), RevisionSequence::new(5)),
				],
			}],
		}
	}

	fn service(byte: u8, generations: Vec<(ValueId, RevisionSequence)>) -> ManifestService {
		ManifestService {
			service: ServiceId::new([byte; 32]),
			state_codec: CodecId::new([byte.wrapping_add(1); 32]),
			state_value: ValueId::new([byte.wrapping_add(2); 32]),
			epoch: ObservationEpoch::new([byte.wrapping_add(3); 32]),
			generations,
		}
	}

	fn u64_at(bytes: &[u8], offset: usize) -> u64 {
		u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("eight bytes"))
	}

	#[test]
	fn manifest_encoding_matches_the_fixed_width_layout() {
		let manifest = sample_manifest();
		let record = encode_revision_record(&manifest);
		let RecordKey::Revision(id) = record.key() else {
			panic!("manifest should produce a revision record");
		};
		let bytes = record.bytes();

		assert_eq!(bytes.len(), 274);
		assert_eq!(&bytes[0x0000..0x0022], MANIFEST_MAGIC);
		assert_eq!(u64_at(bytes, 0x0022), 1);
		assert_eq!(u64_at(bytes, 0x002a), 5);
		assert_eq!(u64_at(bytes, 0x0032), 1);
		assert_eq!(&bytes[0x003a..0x005a], &[0x11; 32]);
		assert_eq!(&bytes[0x005a..0x007a], &[0x22; 32]);
		assert_eq!(&bytes[0x007a..0x009a], &[0x33; 32]);
		assert_eq!(&bytes[0x009a..0x00ba], &[0x44; 32]);
		assert_eq!(u64_at(bytes, 0x00ba), 2);
		assert_eq!(&bytes[0x00c2..0x00e2], &[0x55; 32]);
		assert_eq!(u64_at(bytes, 0x00e2), 2);
		assert_eq!(&bytes[0x00ea..0x010a], &[0x66; 32]);
		assert_eq!(u64_at(bytes, 0x010a), 5);

		assert_eq!(
			decode_revision_record(id, bytes).expect("canonical manifest should decode"),
			manifest,
		);
	}

	#[test]
	fn service_and_generation_entries_require_strict_identity_order() {
		for services in [
			vec![service(2, Vec::new()), service(1, Vec::new())],
			vec![service(1, Vec::new()), service(1, Vec::new())],
		] {
			let manifest = RevisionManifest {
				sequence: RevisionSequence::new(1),
				services,
			};
			let record = encode_revision_record(&manifest);
			let RecordKey::Revision(id) = record.key() else {
				panic!("manifest should produce a revision record");
			};
			let error = decode_revision_record(id, record.bytes())
				.expect_err("unordered or duplicate services should be rejected");
			assert!(matches!(
				error.downcast_ref::<ManifestDecodeError>(),
				Some(ManifestDecodeError::NonCanonicalServiceOrder { index: 1, .. }),
			));
		}

		for keys in [[2, 1], [1, 1]] {
			let manifest = RevisionManifest {
				sequence: RevisionSequence::new(2),
				services: vec![service(
					1,
					keys
						.into_iter()
						.enumerate()
						.map(|(index, key)| {
							(
								ValueId::new([key; 32]),
								RevisionSequence::new(index as u64 + 1),
							)
						})
						.collect(),
				)],
			};
			let record = encode_revision_record(&manifest);
			let RecordKey::Revision(id) = record.key() else {
				panic!("manifest should produce a revision record");
			};
			let error = decode_revision_record(id, record.bytes())
				.expect_err("unordered or duplicate generation keys should be rejected");
			assert!(matches!(
				error.downcast_ref::<ManifestDecodeError>(),
				Some(ManifestDecodeError::NonCanonicalGenerationOrder { index: 1, .. }),
			));
			assert!(matches!(
				error.downcast_ref::<StorageCorruption>(),
				Some(StorageCorruption::Decode { .. }),
			));
		}
	}

	#[test]
	fn generation_sequences_must_be_present_in_the_revision_history() {
		for invalid in [0, 6] {
			let manifest = RevisionManifest {
				sequence: RevisionSequence::new(5),
				services: vec![service(
					1,
					vec![(ValueId::new([1; 32]), RevisionSequence::new(invalid))],
				)],
			};
			let record = encode_revision_record(&manifest);
			let RecordKey::Revision(id) = record.key() else {
				panic!("manifest should produce a revision record");
			};
			let error = decode_revision_record(id, record.bytes())
				.expect_err("invalid generation sequence should be rejected");
			assert!(matches!(
				error.downcast_ref::<ManifestDecodeError>(),
				Some(ManifestDecodeError::InvalidGenerationSequence { generation, .. })
					if generation.get() == invalid,
			));
		}
	}

	#[test]
	fn manifest_bytes_must_be_complete_and_match_their_revision_key() {
		let record = encode_revision_record(&sample_manifest());
		let (_, bytes) = record.into_parts();

		let expected = RevisionId::new([0x99; 32]);
		let error = decode_revision_record(expected, &bytes)
			.expect_err("different revision identity should be rejected");
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::RevisionIdentityMismatch {
				expected: declared,
				actual,
			}) if *declared == expected && *actual == RevisionId::of_manifest(&bytes),
		));

		let mut trailing = bytes.to_vec();
		trailing.push(0);
		let id = RevisionId::of_manifest(&trailing);
		let error =
			decode_revision_record(id, &trailing).expect_err("trailing bytes should be rejected");
		assert!(matches!(
			error.downcast_ref::<ManifestDecodeError>(),
			Some(ManifestDecodeError::TrailingBytes { remaining: 1 }),
		));

		let truncated = &bytes[..bytes.len() - 1];
		let id = RevisionId::of_manifest(truncated);
		let error =
			decode_revision_record(id, truncated).expect_err("truncated bytes should be rejected");
		assert!(matches!(
			error.downcast_ref::<ManifestDecodeError>(),
			Some(ManifestDecodeError::UnexpectedEnd { .. }),
		));
	}
}
