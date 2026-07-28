use std::any::{type_name, TypeId};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use thiserror::Error;

use crate::execution::{ErasedValue, ExecutionState};
use crate::{
	DependencyGeneration, ObservationEpoch, PersistableValue, RevisionId, RevisionSequence, Service,
	ServiceId, ValueId, ValueIdentity,
};

#[derive(Clone)]
pub(crate) struct ErasedServiceState {
	pub(crate) service_id: ServiceId,
	pub(crate) value_id: ValueId,
	#[allow(
		dead_code,
		reason = "encoded state is consumed by the durable revision adapter"
	)]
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
	pub(crate) fn initial(states: Vec<ErasedServiceState>) -> Arc<Self> {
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
			ExecutionState::default(),
		))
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
		let manifest = encode_manifest(sequence, &services);
		let id = RevisionId::of_manifest(&manifest);
		Self {
			id,
			sequence,
			manifest: manifest.into(),
			services,
			service_types,
			execution,
		}
	}
}

fn encode_manifest(
	sequence: RevisionSequence,
	services: &HashMap<TypeId, ServiceRevision>,
) -> Vec<u8> {
	let mut ordered: Vec<&ServiceRevision> = services.values().collect();
	ordered.sort_by_key(|service| service.state.service_id);

	let mut manifest = Vec::new();
	manifest.extend_from_slice(b"pulsars-compiler-revision-manifest");
	manifest.extend_from_slice(&1_u64.to_le_bytes());
	manifest.extend_from_slice(&sequence.get().to_le_bytes());
	manifest.extend_from_slice(&(ordered.len() as u64).to_le_bytes());
	for service in ordered {
		manifest.extend_from_slice(service.state.service_id.as_bytes());
		manifest.extend_from_slice(service.state.value_id.as_bytes());
		manifest.extend_from_slice(service.epoch.as_bytes());
		manifest.extend_from_slice(&(service.generations.len() as u64).to_le_bytes());
		for (key, generation) in &service.generations {
			manifest.extend_from_slice(key.as_bytes());
			manifest.extend_from_slice(&generation.get().to_le_bytes());
		}
	}
	manifest
}
