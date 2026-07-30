use std::any::{type_name, TypeId};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use thiserror::Error;

use crate::execution::{ErasedValue, ExecutionState, ResolutionMemoCache};
use crate::records::decode_service_state_record;
use crate::{
	CodecId, ContentId, DependencyGeneration, EncodedRecord, ObservationEpoch, PersistableValue,
	RecordKey, RevisionId, RevisionSequence, Service, ServiceId, StorageCorruption, StorageError,
	ValueId,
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
		let (encoded, value_id) = state.encode_and_value_id();
		Self {
			service_id: S::SERVICE_ID,
			codec_id: S::State::CODEC_ID,
			value_id,
			encoded: encoded.into(),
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
	generations: Arc<BTreeMap<ValueId, RevisionSequence>>,
	generation_snapshot: ContentId,
}

const MAX_GENERATION_SNAPSHOT_KEYS: usize = 4_096;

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
	services: HashMap<TypeId, Arc<ServiceRevision>>,
	service_types: HashMap<ServiceId, TypeId>,
	pending_records: Arc<[EncodedRecord]>,
	pub(crate) execution: ExecutionState,
}

impl Revision {
	pub(crate) fn initial(
		states: Vec<ErasedServiceState>,
		memo_cache: Arc<ResolutionMemoCache>,
	) -> Arc<Self> {
		let mut services = HashMap::new();
		let mut service_types = HashMap::new();
		let empty_generations = Arc::new(BTreeMap::new());
		let empty_record = encode_generation_record(&empty_generations);
		let RecordKey::DependencyGenerations {
			content: empty_snapshot,
		} = empty_record.key()
		else {
			unreachable!("generation encoder always produces a generation record");
		};
		let mut pending_records = vec![empty_record];
		for state in states {
			let service_type = state.service_type;
			service_types.insert(state.service_id, service_type);
			pending_records.push(state.record());
			services.insert(
				service_type,
				Arc::new(ServiceRevision {
					epoch: ObservationEpoch::fresh(state.service_id),
					state,
					generations: empty_generations.clone(),
					generation_snapshot: empty_snapshot,
				}),
			);
		}
		Arc::new(Self::from_parts(
			RevisionSequence::default(),
			services,
			service_types,
			pending_records,
			ExecutionState::new(memo_cache),
		))
	}

	pub(crate) fn hydrate(
		manifest: RevisionManifest,
		states: HashMap<ServiceId, ErasedServiceState>,
		generations: HashMap<ContentId, Arc<BTreeMap<ValueId, RevisionSequence>>>,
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
				Arc::new(ServiceRevision {
					state,
					epoch: service.epoch,
					generations: generations
						.get(&service.generation_snapshot)
						.expect("validated manifest has one hydrated generation snapshot per service")
						.clone(),
					generation_snapshot: service.generation_snapshot,
				}),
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
			Vec::new(),
			ExecutionState::new(memo_cache),
		))
	}

	pub(crate) fn records(&self) -> Vec<EncodedRecord> {
		let mut records = self.pending_records.to_vec();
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

	#[cfg_attr(
		not(test),
		allow(
			dead_code,
			reason = "typed state convenience is used by compiler tests"
		)
	)]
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
		let mut pending_records = Vec::new();
		let mut changed_generations = BTreeSet::new();

		for (service_type, state) in delta.states {
			let existing = services
				.get_mut(&service_type)
				.ok_or(RevisionBuildError::MissingService(state.service_id))?;
			let existing = Arc::make_mut(existing);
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
			pending_records.push(state.record());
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
			let service = Arc::make_mut(service);
			service.epoch = ObservationEpoch::fresh(service_id);
			Arc::make_mut(&mut service.generations).clear();
			changed_generations.insert(service_type);
		}

		let mut invalidations = delta.invalidations.into_iter().peekable();
		while let Some((service_id, key)) = invalidations.next() {
			let service_type = self
				.service_types
				.get(&service_id)
				.copied()
				.ok_or(RevisionBuildError::MissingService(service_id))?;
			let service = services
				.get_mut(&service_type)
				.expect("service identity and type maps remain aligned");
			let service = Arc::make_mut(service);

			let mut keys = vec![key];
			while invalidations
				.peek()
				.is_some_and(|(next_service, _)| *next_service == service_id)
			{
				keys.push(
					invalidations
						.next()
						.expect("peeked invalidation remains present")
						.1,
				);
			}

			let new_keys = keys
				.iter()
				.filter(|key| !service.generations.contains_key(key))
				.count();
			if service.generations.len().saturating_add(new_keys) > MAX_GENERATION_SNAPSHOT_KEYS {
				service.epoch = ObservationEpoch::fresh(service_id);
				Arc::make_mut(&mut service.generations).clear();
			} else {
				let generations = Arc::make_mut(&mut service.generations);
				for key in keys {
					generations.insert(key, sequence);
				}
			}
			changed_generations.insert(service_type);
		}

		for service_type in changed_generations {
			let service = Arc::make_mut(
				services
					.get_mut(&service_type)
					.expect("changed service remains present"),
			);
			let record = encode_generation_record(&service.generations);
			let RecordKey::DependencyGenerations { content } = record.key() else {
				unreachable!("generation encoder always produces a generation record");
			};
			service.generation_snapshot = content;
			pending_records.push(record);
		}

		Ok(Some(Arc::new(Self::from_parts(
			sequence,
			services,
			self.service_types.clone(),
			pending_records,
			self.execution.successor(),
		))))
	}

	fn from_parts(
		sequence: RevisionSequence,
		services: HashMap<TypeId, Arc<ServiceRevision>>,
		service_types: HashMap<ServiceId, TypeId>,
		pending_records: Vec<EncodedRecord>,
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
			pending_records: pending_records.into(),
			execution,
		}
	}
}

const MANIFEST_MAGIC: &[u8] = b"pulsars-compiler-revision-manifest";
const MANIFEST_VERSION: u64 = 2;
const GENERATION_MAGIC: &[u8] = b"pulsars-compiler-dependency-generations";
const GENERATION_VERSION: u64 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RevisionManifest {
	sequence: RevisionSequence,
	services: Vec<ManifestService>,
}

impl RevisionManifest {
	pub(crate) fn services(&self) -> &[ManifestService] {
		&self.services
	}

	pub(crate) const fn sequence(&self) -> RevisionSequence {
		self.sequence
	}

	fn from_services(
		sequence: RevisionSequence,
		services: &HashMap<TypeId, Arc<ServiceRevision>>,
	) -> Self {
		let mut services: Vec<ManifestService> = services
			.values()
			.map(|service| ManifestService {
				service: service.state.service_id,
				state_codec: service.state.codec_id,
				state_value: service.state.value_id,
				epoch: service.epoch,
				generation_snapshot: service.generation_snapshot,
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
			bytes.extend_from_slice(service.generation_snapshot.as_bytes());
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
			let generation_snapshot = ContentId::new(decoder.read_identity()?);

			services.push(ManifestService {
				service,
				state_codec,
				state_value,
				epoch,
				generation_snapshot,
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
	pub(crate) generation_snapshot: ContentId,
}

pub(crate) fn encode_generation_record(
	generations: &BTreeMap<ValueId, RevisionSequence>,
) -> EncodedRecord {
	let mut bytes = Vec::new();
	bytes.extend_from_slice(GENERATION_MAGIC);
	bytes.extend_from_slice(&GENERATION_VERSION.to_le_bytes());
	write_len(&mut bytes, generations.len());
	for (key, generation) in generations {
		bytes.extend_from_slice(key.as_bytes());
		bytes.extend_from_slice(&generation.get().to_le_bytes());
	}
	let content = ContentId::of_bytes(&bytes);
	EncodedRecord::new(RecordKey::DependencyGenerations { content }, bytes)
}

pub(crate) fn decode_generation_record(
	expected: ContentId,
	revision: RevisionSequence,
	bytes: &[u8],
) -> Result<BTreeMap<ValueId, RevisionSequence>, StorageError> {
	let key = RecordKey::DependencyGenerations { content: expected };
	let generations = decode_generations(revision, bytes).map_err(|source| {
		StorageError::corruption(StorageCorruption::Decode {
			key,
			source: Box::new(source),
		})
	})?;
	if encode_generation_record(&generations).bytes() != bytes {
		return Err(StorageError::corruption(
			StorageCorruption::NonCanonicalEncoding { key },
		));
	}
	let actual = ContentId::of_bytes(bytes);
	if actual != expected {
		return Err(StorageError::corruption(
			StorageCorruption::DependencyGenerationContentMismatch { key, actual },
		));
	}
	Ok(generations)
}

fn decode_generations(
	revision: RevisionSequence,
	bytes: &[u8],
) -> Result<BTreeMap<ValueId, RevisionSequence>, GenerationDecodeError> {
	let mut decoder = ManifestDecoder::new(bytes);
	if decoder.read_exact(GENERATION_MAGIC.len())? != GENERATION_MAGIC {
		return Err(GenerationDecodeError::InvalidMagic);
	}
	let version = decoder.read_u64()?;
	if version != GENERATION_VERSION {
		return Err(GenerationDecodeError::UnsupportedVersion(version));
	}
	let generation_count = decoder.read_len("generation")?;
	if generation_count > MAX_GENERATION_SNAPSHOT_KEYS {
		return Err(GenerationDecodeError::TooManyEntries {
			count: generation_count,
			maximum: MAX_GENERATION_SNAPSHOT_KEYS,
		});
	}
	let mut generations = BTreeMap::new();
	let mut previous_key = None;
	for index in 0..generation_count {
		let key = ValueId::new(decoder.read_identity()?);
		if let Some(previous) = previous_key
			&& previous >= key
		{
			return Err(GenerationDecodeError::NonCanonicalOrder {
				index,
				previous,
				current: key,
			});
		}
		previous_key = Some(key);
		let generation = RevisionSequence::new(decoder.read_u64()?);
		if generation.get() == 0 || generation > revision {
			return Err(GenerationDecodeError::InvalidSequence {
				key,
				generation,
				revision,
			});
		}
		generations.insert(key, generation);
	}
	if decoder.remaining() != 0 {
		return Err(GenerationDecodeError::TrailingBytes {
			remaining: decoder.remaining(),
		});
	}
	Ok(generations)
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
	#[error("revision manifest has {remaining} trailing bytes")]
	TrailingBytes { remaining: usize },
}

#[derive(Debug, Error)]
enum GenerationDecodeError {
	#[error(transparent)]
	Layout(#[from] ManifestDecodeError),
	#[error("dependency-generation snapshot magic is invalid")]
	InvalidMagic,
	#[error("dependency-generation snapshot version {0} is not supported")]
	UnsupportedVersion(u64),
	#[error("dependency-generation snapshot contains {count} entries; maximum is {maximum}")]
	TooManyEntries { count: usize, maximum: usize },
	#[error(
		"dependency-generation entry {index} is not in strict key order \
		 ({previous} then {current})"
	)]
	NonCanonicalOrder {
		index: usize,
		previous: ValueId,
		current: ValueId,
	},
	#[error(
		"dependency-generation key {key} has sequence {generation:?}, \
		 outside revision {revision:?}"
	)]
	InvalidSequence {
		key: ValueId,
		generation: RevisionSequence,
		revision: RevisionSequence,
	},
	#[error("dependency-generation snapshot has {remaining} trailing bytes")]
	TrailingBytes { remaining: usize },
}

#[cfg(test)]
mod tests {
	use std::any::TypeId;
	use std::collections::BTreeMap;
	use std::convert::Infallible;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::sync::{Arc, Mutex};

	use super::{
		decode_generation_record, decode_revision_record, encode_generation_record,
		encode_revision_record, ErasedServiceState, GenerationDecodeError, ManifestDecodeError,
		ManifestService, ResolutionMemoCache, Revision, RevisionDelta, RevisionManifest,
		GENERATION_MAGIC, GENERATION_VERSION, MANIFEST_MAGIC, MAX_GENERATION_SNAPSHOT_KEYS,
	};
	use crate::{
		CodecId, ContentId, ObservationEpoch, PersistableValue, RecordKey, RevisionId,
		RevisionSequence, Service, ServiceId, StorageCorruption, ValueId, ValueIdentity, WeakCompiler,
	};

	static ENCODINGS: AtomicUsize = AtomicUsize::new(0);
	static ENCODING_LOCK: Mutex<()> = Mutex::new(());

	#[derive(Clone)]
	struct EncodingDerivedState(u64);

	impl ValueIdentity for EncodingDerivedState {
		fn value_id(&self) -> ValueId {
			ValueId::scalar(
				b"pulsars/compiler/test/encoding-derived-state/v1",
				&self.encode(),
			)
		}
	}

	impl PersistableValue for EncodingDerivedState {
		const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/test/encoding-derived-state", 1);

		type DecodeError = std::array::TryFromSliceError;

		fn encode(&self) -> Vec<u8> {
			ENCODINGS.fetch_add(1, Ordering::SeqCst);
			self.0.to_le_bytes().to_vec()
		}

		fn encode_and_value_id(&self) -> (Vec<u8>, ValueId) {
			let encoded = self.encode();
			let value_id = ValueId::scalar(b"pulsars/compiler/test/encoding-derived-state/v1", &encoded);
			(encoded, value_id)
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			Ok(Self(u64::from_le_bytes(bytes.try_into()?)))
		}
	}

	struct EncodingService;

	impl Service for EncodingService {
		const SERVICE_ID: ServiceId = ServiceId::new([0x91; 32]);

		type Config = ();
		type State = EncodingDerivedState;
		type Error = Infallible;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, EncodingDerivedState(0)))
		}
	}

	struct UnchangedService;

	impl Service for UnchangedService {
		const SERVICE_ID: ServiceId = ServiceId::new([0x92; 32]);

		type Config = ();
		type State = ();
		type Error = Infallible;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, ()))
		}
	}

	fn sample_manifest() -> RevisionManifest {
		RevisionManifest {
			sequence: RevisionSequence::new(5),
			services: vec![ManifestService {
				service: ServiceId::new([0x11; 32]),
				state_codec: CodecId::new([0x22; 32]),
				state_value: ValueId::new([0x33; 32]),
				epoch: ObservationEpoch::new([0x44; 32]),
				generation_snapshot: ContentId::new([0x55; 32]),
			}],
		}
	}

	fn service(byte: u8) -> ManifestService {
		ManifestService {
			service: ServiceId::new([byte; 32]),
			state_codec: CodecId::new([byte.wrapping_add(1); 32]),
			state_value: ValueId::new([byte.wrapping_add(2); 32]),
			epoch: ObservationEpoch::new([byte.wrapping_add(3); 32]),
			generation_snapshot: ContentId::new([byte.wrapping_add(4); 32]),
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

		assert_eq!(bytes.len(), 218);
		assert_eq!(&bytes[0x0000..0x0022], MANIFEST_MAGIC);
		assert_eq!(u64_at(bytes, 0x0022), 2);
		assert_eq!(u64_at(bytes, 0x002a), 5);
		assert_eq!(u64_at(bytes, 0x0032), 1);
		assert_eq!(&bytes[0x003a..0x005a], &[0x11; 32]);
		assert_eq!(&bytes[0x005a..0x007a], &[0x22; 32]);
		assert_eq!(&bytes[0x007a..0x009a], &[0x33; 32]);
		assert_eq!(&bytes[0x009a..0x00ba], &[0x44; 32]);
		assert_eq!(&bytes[0x00ba..0x00da], &[0x55; 32]);

		assert_eq!(
			decode_revision_record(id, bytes).expect("canonical manifest should decode"),
			manifest,
		);
	}

	#[test]
	fn service_entries_require_strict_identity_order() {
		for services in [vec![service(2), service(1)], vec![service(1), service(1)]] {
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
	}

	#[test]
	fn generation_snapshots_are_canonical_and_content_addressed() {
		let generations = BTreeMap::from([
			(ValueId::new([0x55; 32]), RevisionSequence::new(2)),
			(ValueId::new([0x66; 32]), RevisionSequence::new(5)),
		]);
		let record = encode_generation_record(&generations);
		let RecordKey::DependencyGenerations { content } = record.key() else {
			panic!("generation snapshot should produce a generation record");
		};
		let bytes = record.bytes();
		let entries_offset = GENERATION_MAGIC.len() + 16;
		assert_eq!(u64_at(bytes, GENERATION_MAGIC.len()), GENERATION_VERSION);
		assert_eq!(u64_at(bytes, GENERATION_MAGIC.len() + 8), 2);
		assert_eq!(&bytes[entries_offset..entries_offset + 32], &[0x55; 32]);
		assert_eq!(u64_at(bytes, entries_offset + 32), 2);
		assert_eq!(
			&bytes[entries_offset + 40..entries_offset + 72],
			&[0x66; 32],
		);
		assert_eq!(u64_at(bytes, entries_offset + 72), 5);
		assert_eq!(content, ContentId::of_bytes(bytes));
		assert_eq!(
			decode_generation_record(content, RevisionSequence::new(5), bytes)
				.expect("canonical generation snapshot should decode"),
			generations,
		);
	}

	fn generation_bytes(entries: &[(u8, u64)]) -> Vec<u8> {
		let mut bytes = Vec::new();
		bytes.extend_from_slice(GENERATION_MAGIC);
		bytes.extend_from_slice(&GENERATION_VERSION.to_le_bytes());
		bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
		for (key, generation) in entries {
			bytes.extend_from_slice(&[*key; 32]);
			bytes.extend_from_slice(&generation.to_le_bytes());
		}
		bytes
	}

	#[test]
	fn generation_entries_require_strict_identity_order() {
		for keys in [[2, 1], [1, 1]] {
			let bytes = generation_bytes(&[(keys[0], 1), (keys[1], 2)]);
			let content = ContentId::of_bytes(&bytes);
			let error = decode_generation_record(content, RevisionSequence::new(2), &bytes)
				.expect_err("unordered or duplicate generation keys should be rejected");
			assert!(matches!(
				error.downcast_ref::<GenerationDecodeError>(),
				Some(GenerationDecodeError::NonCanonicalOrder { index: 1, .. }),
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
			let bytes = generation_bytes(&[(1, invalid)]);
			let content = ContentId::of_bytes(&bytes);
			let error = decode_generation_record(content, RevisionSequence::new(5), &bytes)
				.expect_err("invalid generation sequence should be rejected");
			assert!(matches!(
				error.downcast_ref::<GenerationDecodeError>(),
				Some(GenerationDecodeError::InvalidSequence { generation, .. })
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

	#[test]
	fn erased_service_state_can_encode_and_identify_large_state_in_one_pass() {
		let _encoding = ENCODING_LOCK
			.lock()
			.expect("encoding test lock should remain usable");
		ENCODINGS.store(0, Ordering::SeqCst);
		let state = ErasedServiceState::new::<EncodingService>(EncodingDerivedState(7));

		assert_eq!(state.encoded.as_ref(), 7_u64.to_le_bytes());
		assert_eq!(
			state.value_id,
			ValueId::scalar(
				b"pulsars/compiler/test/encoding-derived-state/v1",
				&7_u64.to_le_bytes(),
			),
		);
		assert_eq!(ENCODINGS.load(Ordering::SeqCst), 1);
	}

	#[test]
	fn successor_shares_unchanged_services_and_bounds_generation_snapshots() {
		let _encoding = ENCODING_LOCK
			.lock()
			.expect("encoding test lock should remain usable");
		let revision = Revision::initial(
			vec![
				ErasedServiceState::new::<EncodingService>(EncodingDerivedState(0)),
				ErasedServiceState::new::<UnchangedService>(()),
			],
			Arc::new(ResolutionMemoCache::new(usize::MAX)),
		);
		let unchanged_before = revision
			.services
			.get(&TypeId::of::<UnchangedService>())
			.expect("unchanged service should exist")
			.clone();
		let epoch_before = revision
			.generation::<EncodingService>(ValueId::new([0xff; 32]))
			.expect("service generation should exist")
			.epoch();
		let mut delta = RevisionDelta::default();
		for index in 0..=MAX_GENERATION_SNAPSHOT_KEYS {
			delta.invalidate(
				EncodingService::SERVICE_ID,
				ValueId::scalar(
					b"pulsars/compiler/test/generation-key/v1",
					&(index as u64).to_le_bytes(),
				),
			);
		}

		let successor = revision
			.successor(delta)
			.expect("successor should build")
			.expect("non-empty delta should publish a successor");
		let changed = successor
			.services
			.get(&TypeId::of::<EncodingService>())
			.expect("changed service should exist");
		let unchanged_after = successor
			.services
			.get(&TypeId::of::<UnchangedService>())
			.expect("unchanged service should exist");

		assert!(Arc::ptr_eq(&unchanged_before, unchanged_after));
		assert!(changed.generations.is_empty());
		assert_ne!(changed.epoch, epoch_before);
		assert!(successor
			.records()
			.iter()
			.any(|record| matches!(record.key(), RecordKey::DependencyGenerations { .. },)));
	}
}
