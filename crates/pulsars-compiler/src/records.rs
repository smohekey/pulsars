use crate::value::ArtifactCodec;
use crate::{
	Artifact, ContentId, EncodedRecord, PersistableValue, RecordKey, Service, StorageCorruption,
	StorageError, ValueId,
};

pub(crate) fn encode_artifact_record<T: Artifact>(
	codec: &ArtifactCodec<T>,
	value: &T,
) -> EncodedRecord {
	EncodedRecord::new(
		artifact_key::<T>(codec, value.content_id()),
		codec.encode(value),
	)
}

pub(crate) fn decode_artifact_record<T: Artifact>(
	codec: &ArtifactCodec<T>,
	expected_content: ContentId,
	bytes: &[u8],
) -> Result<T, StorageError> {
	let key = artifact_key::<T>(codec, expected_content);
	let value = codec.decode(bytes).map_err(|source| {
		StorageError::corruption(StorageCorruption::Decode {
			key,
			source: Box::new(source),
		})
	})?;
	let actual = value.content_id();
	if actual != expected_content {
		return Err(StorageError::corruption(
			StorageCorruption::ArtifactContentMismatch { key, actual },
		));
	}
	if codec.encode(&value).as_ref() != bytes {
		return Err(StorageError::corruption(
			StorageCorruption::NonCanonicalEncoding { key },
		));
	}
	Ok(value)
}

#[allow(
	dead_code,
	reason = "the typed service-state encoder remains codec substrate for erased revision storage"
)]
pub(crate) fn encode_service_state_record<S: Service>(state: &S::State) -> EncodedRecord {
	let (encoded, value_id) = state.encode_and_value_id();
	EncodedRecord::new(service_state_key::<S>(value_id), encoded)
}

pub(crate) fn decode_service_state_record<S: Service>(
	expected_value: ValueId,
	bytes: &[u8],
) -> Result<S::State, StorageError> {
	let key = service_state_key::<S>(expected_value);
	let state = S::State::decode(bytes).map_err(|source| {
		StorageError::corruption(StorageCorruption::Decode {
			key,
			source: Box::new(source),
		})
	})?;
	let (encoded, actual) = state.encode_and_value_id();
	if actual != expected_value {
		return Err(StorageError::corruption(
			StorageCorruption::ServiceStateValueMismatch { key, actual },
		));
	}
	if encoded.as_slice() != bytes {
		return Err(StorageError::corruption(
			StorageCorruption::NonCanonicalEncoding { key },
		));
	}
	Ok(state)
}

fn artifact_key<T: Artifact>(codec: &ArtifactCodec<T>, content: ContentId) -> RecordKey {
	RecordKey::Artifact {
		schema: T::SCHEMA_ID,
		codec: codec.id(),
		content,
	}
}

fn service_state_key<S: Service>(value: ValueId) -> RecordKey {
	RecordKey::ServiceState {
		service: S::SERVICE_ID,
		codec: S::State::CODEC_ID,
		value,
	}
}

#[cfg(test)]
mod tests {
	use std::convert::Infallible;

	use thiserror::Error;

	use super::{
		decode_artifact_record, decode_service_state_record, encode_artifact_record,
		encode_service_state_record,
	};
	use crate::value::artifact_codec;
	use crate::{
		Artifact, CodecId, ContentId, Durable, PersistableValue, RecordKey, SchemaId, Service,
		ServiceId, StorageCorruption, ValueId, ValueIdentity, WeakCompiler,
	};

	#[derive(Clone, Debug, Eq, PartialEq)]
	struct StoredValue(u8);

	impl ValueIdentity for StoredValue {
		fn value_id(&self) -> ValueId {
			ValueId::artifact(Self::SCHEMA_ID, self.content_id())
		}
	}

	impl Artifact for StoredValue {
		type Persistence = Durable;

		const SCHEMA_ID: SchemaId = SchemaId::new([61; 32]);

		fn content_id(&self) -> ContentId {
			ContentId::of_bytes(&[self.0])
		}
	}

	#[derive(Debug, Error)]
	#[error("stored test value is empty")]
	struct EmptyValue;

	impl PersistableValue for StoredValue {
		const CODEC_ID: CodecId = CodecId::declared("pulsars/compiler/test/stored-value", 1);

		type DecodeError = EmptyValue;

		fn encode(&self) -> Vec<u8> {
			vec![self.0]
		}

		fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
			match bytes {
				[] => Err(EmptyValue),
				[value] | [0, value] => Ok(Self(*value)),
				[value, ..] => Ok(Self(*value)),
			}
		}
	}

	struct StoredService;

	impl Service for StoredService {
		const SERVICE_ID: ServiceId = ServiceId::new([62; 32]);

		type Config = ();
		type State = StoredValue;
		type Error = Infallible;

		fn create((): Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
			Ok((Self, StoredValue(0)))
		}
	}

	#[test]
	fn artifact_and_service_state_records_use_typed_semantic_keys() {
		let value = StoredValue(7);
		let codec = artifact_codec::<StoredValue>().expect("artifact should be durable");

		let artifact = encode_artifact_record(&codec, &value);
		assert_eq!(
			artifact.key(),
			RecordKey::Artifact {
				schema: StoredValue::SCHEMA_ID,
				codec: StoredValue::CODEC_ID,
				content: value.content_id(),
			},
		);
		assert_eq!(artifact.bytes(), &[7]);
		assert_eq!(
			decode_artifact_record(&codec, value.content_id(), artifact.bytes())
				.expect("artifact should validate"),
			value,
		);

		let state = encode_service_state_record::<StoredService>(&value);
		assert_eq!(
			state.key(),
			RecordKey::ServiceState {
				service: StoredService::SERVICE_ID,
				codec: StoredValue::CODEC_ID,
				value: value.value_id(),
			},
		);
		assert_eq!(state.bytes(), &[7]);
		assert_eq!(
			decode_service_state_record::<StoredService>(value.value_id(), state.bytes())
				.expect("service state should validate"),
			value,
		);
	}

	#[test]
	fn decode_failures_retain_the_corruption_kind_and_concrete_codec_error() {
		let value = StoredValue(7);
		let codec = artifact_codec::<StoredValue>().expect("artifact should be durable");
		let error =
			decode_artifact_record(&codec, value.content_id(), &[]).expect_err("empty bytes should fail");

		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::Decode { .. }),
		));
		assert!(error.is::<EmptyValue>());
	}

	#[test]
	fn decoded_identities_must_match_their_record_keys() {
		let value = StoredValue(7);
		let other = StoredValue(8);
		let codec = artifact_codec::<StoredValue>().expect("artifact should be durable");

		let error = decode_artifact_record(&codec, other.content_id(), &value.encode())
			.expect_err("artifact content should match its key");
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::ArtifactContentMismatch { actual, .. })
				if *actual == value.content_id(),
		));

		let error = decode_service_state_record::<StoredService>(other.value_id(), &value.encode())
			.expect_err("service state should match its key");
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::ServiceStateValueMismatch { actual, .. })
				if *actual == value.value_id(),
		));
	}

	#[test]
	fn permissive_decoders_cannot_admit_non_canonical_record_bytes() {
		let value = StoredValue(7);
		let codec = artifact_codec::<StoredValue>().expect("artifact should be durable");
		let bytes = [0, 7];

		let error = decode_artifact_record(&codec, value.content_id(), &bytes)
			.expect_err("artifact bytes should be canonical");
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::NonCanonicalEncoding { .. }),
		));

		let error = decode_service_state_record::<StoredService>(value.value_id(), &bytes)
			.expect_err("service-state bytes should be canonical");
		assert!(matches!(
			error.downcast_ref::<StorageCorruption>(),
			Some(StorageCorruption::NonCanonicalEncoding { .. }),
		));
	}
}
