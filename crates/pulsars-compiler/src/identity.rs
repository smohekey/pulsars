use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

macro_rules! identity_type {
	($(#[$meta:meta])* $name:ident) => {
		$(#[$meta])*
		#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
		pub struct $name([u8; 32]);

		impl $name {
			/// Constructs an identity from canonical bytes.
			#[must_use]
			pub const fn new(bytes: [u8; 32]) -> Self {
				Self(bytes)
			}

			/// Returns the canonical identity bytes.
			#[must_use]
			pub const fn as_bytes(&self) -> &[u8; 32] {
				&self.0
			}
		}

		impl fmt::Debug for $name {
			fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
				formatter.write_str(concat!(stringify!($name), "("))?;
				write_hex(&self.0, formatter)?;
				formatter.write_str(")")
			}
		}

		impl fmt::Display for $name {
			fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
				write_hex(&self.0, formatter)
			}
		}
	};
}

identity_type!(
	/// Stable identity of one artifact schema.
	SchemaId
);
identity_type!(
	/// Stable identity of one compiler service and its revisioned state namespace.
	ServiceId
);
identity_type!(
	/// Stable identity of one deterministic persistence codec.
	CodecId
);
identity_type!(
	/// Stable identity of one input or output value shape.
	ShapeId
);
identity_type!(
	/// Stable identity of one exact input/output query shape.
	QueryId
);
identity_type!(
	/// Stable identity of one concrete query invocation.
	InvocationId
);
identity_type!(
	/// Stable identity of one resolver implementation declaration.
	ImplementationId
);
identity_type!(
	/// Storage-neutral content identity of one semantic compiler revision.
	RevisionId
);
identity_type!(
	/// Continuity identity of one service's external observations.
	ObservationEpoch
);
identity_type!(
	/// Stable logical identity of one entity in the compiler graph.
	EntityId
);
identity_type!(
	/// Content address of one immutable artifact value.
	ContentId
);
identity_type!(
	/// Stable incremental identity of one scalar, artifact, entity, or composite value.
	ValueId
);

/// Monotonic publication number within one compiler revision history.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RevisionSequence(u64);

impl RevisionSequence {
	/// Constructs a sequence from its durable numeric representation.
	#[must_use]
	pub const fn new(value: u64) -> Self {
		Self(value)
	}

	/// Returns the durable numeric representation.
	#[must_use]
	pub const fn get(self) -> u64 {
		self.0
	}

	pub(crate) fn next(self) -> Option<Self> {
		self.0.checked_add(1).map(Self)
	}
}

/// Generation observed for one service-scoped dependency key.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DependencyGeneration {
	epoch: ObservationEpoch,
	revision: RevisionSequence,
}

impl DependencyGeneration {
	/// Constructs a generation from its service epoch and publication sequence.
	#[must_use]
	pub const fn new(epoch: ObservationEpoch, revision: RevisionSequence) -> Self {
		Self { epoch, revision }
	}

	/// Returns the observation-continuity epoch.
	#[must_use]
	pub const fn epoch(self) -> ObservationEpoch {
		self.epoch
	}

	/// Returns the publication sequence at which the key was invalidated.
	#[must_use]
	pub const fn revision(self) -> RevisionSequence {
		self.revision
	}
}

impl SchemaId {
	/// Constructs a handwritten schema identity from its stable declaration.
	#[must_use]
	pub const fn declared(name: &str, version: u64, structure: [u8; 32]) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/schema/v1");
		hasher.write_str(name);
		hasher.write_u64(version);
		hasher.write_bytes(&structure);
		Self(hasher.finish())
	}
}

impl ServiceId {
	/// Constructs a stable service identity from an explicit versioned declaration.
	#[must_use]
	pub const fn declared(name: &str, version: u64, structure: [u8; 32]) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/service/v1");
		hasher.write_str(name);
		hasher.write_u64(version);
		hasher.write_bytes(&structure);
		Self(hasher.finish())
	}
}

impl CodecId {
	/// Constructs a stable codec identity from an explicit versioned declaration.
	#[must_use]
	pub const fn declared(name: &str, version: u64) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/codec/v1");
		hasher.write_str(name);
		hasher.write_u64(version);
		Self(hasher.finish())
	}

	pub(crate) fn output(shape: ShapeId, children: &[Self]) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/output-codec/v1");
		hasher.write_bytes(shape.as_bytes());
		hasher.write_u64(children.len() as u64);
		for child in children {
			hasher.write_bytes(child.as_bytes());
		}
		Self(hasher.finish())
	}
}

impl ShapeId {
	/// Constructs a framework-defined named shape.
	#[must_use]
	pub const fn named(name: &str) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/shape/named/v1");
		hasher.write_str(name);
		Self(hasher.finish())
	}

	/// Constructs the shape of one artifact schema.
	#[must_use]
	pub const fn artifact(schema: SchemaId) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/shape/artifact/v1");
		hasher.write_bytes(schema.as_bytes());
		Self(hasher.finish())
	}

	/// Constructs a domain-separated composite shape.
	#[must_use]
	pub const fn composite(domain: &str, children: &[Self]) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/shape/composite/v1");
		hasher.write_str(domain);
		hasher.write_u64(children.len() as u64);
		let mut index = 0;
		while index < children.len() {
			hasher.write_bytes(children[index].as_bytes());
			index += 1;
		}
		Self(hasher.finish())
	}
}

impl QueryId {
	/// Constructs the durable routing identity of an exact query shape.
	#[must_use]
	pub const fn of(input: ShapeId, output: ShapeId) -> Self {
		let mut hasher = StableHasher::new(b"pulsars/compiler/query/v1");
		hasher.write_bytes(input.as_bytes());
		hasher.write_bytes(output.as_bytes());
		Self(hasher.finish())
	}
}

impl InvocationId {
	/// Constructs an invocation identity from its query and complete resolved input.
	#[must_use]
	pub fn of(query: QueryId, input: ValueId) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/invocation/v1",
			[query.as_bytes().as_slice(), input.as_bytes().as_slice()],
		))
	}
}

impl ImplementationId {
	/// Constructs a durable identity from a query and numeric implementation version.
	#[must_use]
	pub fn version(query: QueryId, version: u64) -> Self {
		let version = version.to_le_bytes();
		Self(hash_parts(
			b"pulsars/compiler/implementation/version/v1",
			[query.as_bytes().as_slice(), version.as_slice()],
		))
	}

	/// Constructs a durable identity from a query and generated implementation fingerprint.
	#[must_use]
	pub fn fingerprint(query: QueryId, fingerprint: [u8; 32]) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/implementation/fingerprint/v1",
			[query.as_bytes().as_slice(), fingerprint.as_slice()],
		))
	}
}

impl RevisionId {
	pub(crate) fn of_manifest(bytes: &[u8]) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/revision-manifest/v1",
			[bytes],
		))
	}
}

impl ObservationEpoch {
	pub(crate) fn fresh(service: ServiceId) -> Self {
		static NEXT_EPOCH: AtomicU64 = AtomicU64::new(0);

		let counter = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed).to_le_bytes();
		let process = std::process::id().to_le_bytes();
		let time = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.unwrap_or_default()
			.as_nanos()
			.to_le_bytes();
		Self(hash_parts(
			b"pulsars/compiler/observation-epoch/v1",
			[
				service.as_bytes().as_slice(),
				process.as_slice(),
				time.as_slice(),
				counter.as_slice(),
			],
		))
	}
}

impl EntityId {
	pub(crate) fn output(invocation: InvocationId, path: &[u8]) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/output-entity/v1",
			[invocation.as_bytes().as_slice(), path],
		))
	}
}

impl ContentId {
	/// Content-addresses canonical bytes.
	#[must_use]
	pub fn of_bytes(bytes: &[u8]) -> Self {
		Self(hash_parts(b"pulsars/compiler/artifact-content/v1", [bytes]))
	}
}

impl ValueId {
	/// Constructs an artifact-value identity from its schema and content.
	#[must_use]
	pub fn artifact(schema: SchemaId, content: ContentId) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/value/artifact/v1",
			[schema.as_bytes().as_slice(), content.as_bytes().as_slice()],
		))
	}

	/// Constructs an entity-value identity from its artifact schema and logical entity.
	#[must_use]
	pub fn entity(schema: SchemaId, entity: EntityId) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/value/entity/v1",
			[schema.as_bytes().as_slice(), entity.as_bytes().as_slice()],
		))
	}

	/// Constructs a framework or application-domain scalar identity.
	#[must_use]
	pub fn scalar(domain: &[u8], bytes: &[u8]) -> Self {
		Self(hash_parts(
			b"pulsars/compiler/value/scalar/v1",
			[domain, bytes],
		))
	}

	/// Constructs an ordered composite value identity.
	#[must_use]
	pub fn composite(domain: &[u8], members: impl IntoIterator<Item = Self>) -> Self {
		let members: Vec<Self> = members.into_iter().collect();
		let mut hasher = Sha256::new();
		write_hash_part(&mut hasher, b"pulsars/compiler/value/composite/v1");
		write_hash_part(&mut hasher, domain);
		hasher.update((members.len() as u64).to_le_bytes());
		for member in members {
			write_hash_part(&mut hasher, member.as_bytes());
		}
		Self(hasher.finalize().into())
	}
}

fn hash_parts<'a>(domain: &[u8], parts: impl IntoIterator<Item = &'a [u8]>) -> [u8; 32] {
	let mut hasher = Sha256::new();
	write_hash_part(&mut hasher, domain);
	for part in parts {
		write_hash_part(&mut hasher, part);
	}
	hasher.finalize().into()
}

fn write_hash_part(hasher: &mut Sha256, bytes: &[u8]) {
	hasher.update((bytes.len() as u64).to_le_bytes());
	hasher.update(bytes);
}

fn write_hex(bytes: &[u8; 32], formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
	for byte in bytes {
		write!(formatter, "{byte:02x}")?;
	}
	Ok(())
}

/// Const-friendly, deterministic 256-bit mixer used only for static routing IDs.
///
/// Artifact content and runtime value identities use SHA-256 above. Static shape
/// composition must be available in associated constants, so it uses four
/// independent FNV-style lanes with additional cross-lane mixing.
struct StableHasher([u64; 4]);

impl StableHasher {
	const fn new(domain: &[u8]) -> Self {
		let mut this = Self([
			0xcbf2_9ce4_8422_2325,
			0x8422_2325_cbf2_9ce4,
			0x9e37_79b1_85eb_ca87,
			0xd6e8_feb8_6659_fd93,
		]);
		this.write_u64(domain.len() as u64);
		this.write_bytes(domain);
		this
	}

	const fn write_str(&mut self, value: &str) {
		self.write_u64(value.len() as u64);
		self.write_bytes(value.as_bytes());
	}

	const fn write_u64(&mut self, value: u64) {
		self.write_bytes(&value.to_le_bytes());
	}

	const fn write_bytes(&mut self, bytes: &[u8]) {
		let primes = [
			0x0000_0100_0000_01b3,
			0x0000_0100_0000_01e7,
			0x0000_0100_0000_0207,
			0x0000_0100_0000_024d,
		];
		let mut index = 0;
		while index < bytes.len() {
			let byte = bytes[index] as u64;
			let mut lane = 0;
			while lane < self.0.len() {
				self.0[lane] ^= byte.wrapping_add((lane as u64) << 8);
				self.0[lane] = self.0[lane].wrapping_mul(primes[lane]);
				self.0[lane] ^= self.0[(lane + 1) % 4].rotate_left((lane * 11 + 7) as u32);
				lane += 1;
			}
			index += 1;
		}
	}

	const fn finish(mut self) -> [u8; 32] {
		let mut round = 0;
		while round < 8 {
			let mut lane = 0;
			while lane < self.0.len() {
				let neighbor = self.0[(lane + 1) % 4];
				self.0[lane] ^= neighbor.rotate_left((round * 7 + lane * 5 + 3) as u32);
				self.0[lane] = self.0[lane].wrapping_mul(0x9e37_79b1_85eb_ca87);
				self.0[lane] ^= self.0[lane] >> 29;
				lane += 1;
			}
			round += 1;
		}

		let mut bytes = [0; 32];
		let mut lane = 0;
		while lane < self.0.len() {
			let value = self.0[lane].to_le_bytes();
			let mut byte = 0;
			while byte < value.len() {
				bytes[lane * 8 + byte] = value[byte];
				byte += 1;
			}
			lane += 1;
		}
		bytes
	}
}

#[cfg(test)]
mod tests {
	use super::{CodecId, QueryId, SchemaId, ShapeId};

	#[test]
	fn static_shape_composition_is_domain_separated() {
		const STRUCTURE: [u8; 32] = [7; 32];
		const SCHEMA: SchemaId = SchemaId::declared("example/source", 1, STRUCTURE);
		const ARTIFACT: ShapeId = ShapeId::artifact(SCHEMA);
		const OPTIONAL: ShapeId = ShapeId::composite("option", &[ARTIFACT]);
		const MANY: ShapeId = ShapeId::composite("many", &[ARTIFACT]);
		const QUERY: QueryId = QueryId::of(ARTIFACT, OPTIONAL);

		assert_ne!(OPTIONAL, MANY);
		assert_ne!(QUERY.as_bytes(), ARTIFACT.as_bytes());
		assert_eq!(QUERY, QueryId::of(ARTIFACT, OPTIONAL));
	}

	#[test]
	fn codec_declarations_are_name_and_version_scoped() {
		const FIRST: CodecId = CodecId::declared("example/codec", 1);
		const SAME: CodecId = CodecId::declared("example/codec", 1);
		const NEW_VERSION: CodecId = CodecId::declared("example/codec", 2);
		const OTHER: CodecId = CodecId::declared("example/other-codec", 1);

		assert_eq!(FIRST, SAME);
		assert_ne!(FIRST, NEW_VERSION);
		assert_ne!(FIRST, OTHER);
	}
}
