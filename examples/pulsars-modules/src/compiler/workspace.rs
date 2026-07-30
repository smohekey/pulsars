use std::{collections::BTreeMap, convert::Infallible, fmt, sync::Arc};

use pulsars_compiler::{
	observe, CodecId, MutableService, Observations, PersistableValue, Service, ServiceAccessError,
	ServiceId, ValueId, ValueIdentity, WeakCompiler,
};

use super::ModuleId;

/// Initial source map used only when creating a new compiler history.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceConfig {
	modules: BTreeMap<ModuleId, Arc<str>>,
}

impl WorkspaceConfig {
	/// Adds or replaces one initial module.
	#[must_use]
	pub fn with_module(mut self, module: ModuleId, text: impl Into<Arc<str>>) -> Self {
		self.modules.insert(module, text.into());
		self
	}
}

/// Immutable workspace source-map snapshot stored in each compiler revision.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceState {
	modules: BTreeMap<ModuleId, Arc<str>>,
}

impl WorkspaceState {
	/// Returns one module's source from this immutable snapshot.
	#[must_use]
	pub fn source(&self, module: &ModuleId) -> Option<Arc<str>> {
		self.modules.get(module).cloned()
	}

	/// Returns the number of source modules in this snapshot.
	#[must_use]
	pub fn len(&self) -> usize {
		self.modules.len()
	}

	/// Returns whether this snapshot contains no modules.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.modules.is_empty()
	}
}

impl ValueIdentity for WorkspaceState {
	fn value_id(&self) -> ValueId {
		ValueId::scalar(
			b"pulsars/examples/modules/workspace-state/v1",
			&self.encode(),
		)
	}
}

impl PersistableValue for WorkspaceState {
	const CODEC_ID: CodecId = CodecId::declared("pulsars/examples/modules/workspace-state", 1);

	type DecodeError = WorkspaceDecodeError;

	fn encode(&self) -> Vec<u8> {
		let mut bytes = Vec::new();
		write_len(&mut bytes, self.modules.len());
		for (module, text) in &self.modules {
			write_bytes(&mut bytes, module.as_str().as_bytes());
			write_bytes(&mut bytes, text.as_bytes());
		}
		bytes
	}

	fn encode_and_value_id(&self) -> (Vec<u8>, ValueId) {
		let encoded = self.encode();
		let value_id = ValueId::scalar(b"pulsars/examples/modules/workspace-state/v1", &encoded);
		(encoded, value_id)
	}

	fn decode(bytes: &[u8]) -> Result<Self, Self::DecodeError> {
		let mut decoder = Decoder::new(bytes);
		let count = decoder.read_len()?;
		let mut modules = BTreeMap::new();
		let mut previous: Option<ModuleId> = None;

		for _ in 0..count {
			let module = ModuleId::new(decoder.read_text()?);
			if previous
				.as_ref()
				.is_some_and(|previous| previous >= &module)
			{
				return Err(WorkspaceDecodeError::NonCanonicalOrder);
			}
			let text: Arc<str> = decoder.read_text()?.into();
			previous = Some(module.clone());
			modules.insert(module, text);
		}
		decoder.finish()?;
		Ok(Self { modules })
	}
}

/// Failure to decode a canonical workspace revision snapshot.
#[derive(Debug)]
#[non_exhaustive]
pub enum WorkspaceDecodeError {
	/// The encoded snapshot ended before a declared value was complete.
	Truncated,
	/// A string field was not valid UTF-8.
	InvalidUtf8(std::str::Utf8Error),
	/// Module entries were not strictly sorted and unique.
	NonCanonicalOrder,
	/// Bytes remained after the declared module entries.
	TrailingBytes,
	/// A declared byte length cannot be represented on this platform.
	LengthOverflow,
}

impl fmt::Display for WorkspaceDecodeError {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Truncated => formatter.write_str("workspace state is truncated"),
			Self::InvalidUtf8(_) => formatter.write_str("workspace state contains invalid UTF-8"),
			Self::NonCanonicalOrder => {
				formatter.write_str("workspace modules are not strictly sorted and unique")
			}
			Self::TrailingBytes => formatter.write_str("workspace state has trailing bytes"),
			Self::LengthOverflow => {
				formatter.write_str("workspace state length exceeds the platform limit")
			}
		}
	}
}

impl std::error::Error for WorkspaceDecodeError {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::InvalidUtf8(source) => Some(source),
			_ => None,
		}
	}
}

/// Revisioned language workspace attached to one compiler instance.
pub struct Workspace;

impl Workspace {
	/// Reads one module from the ambient compiler revision and records the
	/// module identity as a fine-grained dependency.
	pub fn read_source(module: ModuleId) -> Result<Option<Arc<str>>, ServiceAccessError> {
		observe::<Self, _, _, _>(module.clone(), move |_, state| state.source(&module))
	}
}

impl Service for Workspace {
	const SERVICE_ID: ServiceId =
		ServiceId::declared("pulsars/examples/modules/workspace", 1, [0; 32]);

	type Config = WorkspaceConfig;
	type State = WorkspaceState;
	type Error = Infallible;

	fn create(config: Self::Config, _: WeakCompiler) -> Result<(Self, Self::State), Self::Error> {
		Ok((
			Self,
			WorkspaceState {
				modules: config.modules,
			},
		))
	}
}

/// Scoped mutation facade for changing one workspace candidate snapshot.
pub struct WorkspaceUpdate<'a> {
	state: &'a mut WorkspaceState,
	observations: Observations<'a, Workspace>,
}

impl WorkspaceUpdate<'_> {
	/// Sets one module's complete source text.
	///
	/// Returns `true` only when the candidate snapshot changed.
	pub fn set(&mut self, module: ModuleId, text: impl Into<Arc<str>>) -> bool {
		let text = text.into();
		if self
			.state
			.modules
			.get(&module)
			.is_some_and(|current| current == &text)
		{
			return false;
		}
		self.state.modules.insert(module.clone(), text);
		self.observations.invalidate(module);
		true
	}

	/// Removes one module, returning whether it existed.
	pub fn remove(&mut self, module: &ModuleId) -> bool {
		if self.state.modules.remove(module).is_none() {
			return false;
		}
		self.observations.invalidate(module.clone());
		true
	}

	/// Replaces the complete source map and invalidates the workspace namespace.
	pub fn replace(&mut self, modules: BTreeMap<ModuleId, Arc<str>>) {
		if self.state.modules != modules {
			self.state.modules = modules;
			self.observations.reset();
		}
	}
}

impl MutableService for Workspace {
	type Update<'a> = WorkspaceUpdate<'a>;

	fn update<'a>(
		&'a self,
		state: &'a mut Self::State,
		observations: Observations<'a, Self>,
	) -> Self::Update<'a> {
		WorkspaceUpdate {
			state,
			observations,
		}
	}
}

fn write_len(bytes: &mut Vec<u8>, len: usize) {
	bytes.extend_from_slice(&(len as u64).to_le_bytes());
}

fn write_bytes(output: &mut Vec<u8>, bytes: &[u8]) {
	write_len(output, bytes.len());
	output.extend_from_slice(bytes);
}

struct Decoder<'a> {
	remaining: &'a [u8],
}

impl<'a> Decoder<'a> {
	const fn new(bytes: &'a [u8]) -> Self {
		Self { remaining: bytes }
	}

	fn read_len(&mut self) -> Result<usize, WorkspaceDecodeError> {
		let bytes = self.take(std::mem::size_of::<u64>())?;
		let len = u64::from_le_bytes(
			bytes
				.try_into()
				.expect("read_len requested the exact u64 width"),
		);
		usize::try_from(len).map_err(|_| WorkspaceDecodeError::LengthOverflow)
	}

	fn read_text(&mut self) -> Result<&'a str, WorkspaceDecodeError> {
		let len = self.read_len()?;
		std::str::from_utf8(self.take(len)?).map_err(WorkspaceDecodeError::InvalidUtf8)
	}

	fn take(&mut self, len: usize) -> Result<&'a [u8], WorkspaceDecodeError> {
		if self.remaining.len() < len {
			return Err(WorkspaceDecodeError::Truncated);
		}
		let (value, remaining) = self.remaining.split_at(len);
		self.remaining = remaining;
		Ok(value)
	}

	fn finish(self) -> Result<(), WorkspaceDecodeError> {
		if self.remaining.is_empty() {
			Ok(())
		} else {
			Err(WorkspaceDecodeError::TrailingBytes)
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{
		convert::Infallible,
		future::Future,
		pin::pin,
		task::{Context, Poll, Waker},
	};

	use pulsars_compiler::{Compiler, MemoryStorage, Mutation, PersistableValue};

	use super::*;

	fn block_on<F: Future>(future: F) -> F::Output {
		let mut future = pin!(future);
		let waker = Waker::noop();
		let mut context = Context::from_waker(waker);
		loop {
			match future.as_mut().poll(&mut context) {
				Poll::Ready(value) => return value,
				Poll::Pending => std::thread::yield_now(),
			}
		}
	}

	fn set_source(
		mutation: &mut Mutation<'_>,
		module: ModuleId,
		text: &'static str,
	) -> Result<bool, pulsars_compiler::ServiceUpdateError<Infallible>> {
		mutation
			.update::<Workspace, _, _, _>(|workspace| Ok::<_, Infallible>(workspace.set(module, text)))
	}

	#[test]
	fn workspace_state_round_trips_canonically() {
		let state = WorkspaceState {
			modules: BTreeMap::from([
				(ModuleId::new("app"), Arc::from("import core;")),
				(ModuleId::new("core"), Arc::from("let answer = 42;")),
			]),
		};

		let encoded = state.encode();
		assert_eq!(WorkspaceState::decode(&encoded).unwrap(), state);

		let mut trailing = encoded;
		trailing.push(0);
		assert!(matches!(
			WorkspaceState::decode(&trailing),
			Err(WorkspaceDecodeError::TrailingBytes)
		));
	}

	#[test]
	fn workspace_edits_publish_revisioned_persistable_snapshots() {
		let storage = MemoryStorage::new();
		let main = ModuleId::new("main");
		let config = WorkspaceConfig::default().with_module(main.clone(), "let value = 1;");
		let mut builder = Compiler::builder();
		builder
			.storage(storage.clone())
			.service::<Workspace>(Some(config));
		let compiler = block_on(builder.build()).unwrap();

		let initial_revision = compiler.revision_id();
		let initial = block_on(compiler.read(async || Workspace::read_source(main.clone())))
			.unwrap()
			.unwrap();
		assert_eq!(initial.as_ref(), "let value = 1;");

		assert!(block_on(compiler.mutate(|mutation| set_source(
			mutation,
			main.clone(),
			"let value = 2;"
		)))
		.unwrap());
		assert_ne!(compiler.revision_id(), initial_revision);

		let edited_revision = compiler.revision_id();
		assert!(!block_on(compiler.mutate(|mutation| set_source(
			mutation,
			main.clone(),
			"let value = 2;"
		)))
		.unwrap());
		assert_eq!(compiler.revision_id(), edited_revision);

		let mut reopened = Compiler::builder();
		reopened.storage(storage).service::<Workspace>(Some(
			WorkspaceConfig::default().with_module(main.clone(), "ignored for an existing history"),
		));
		let reopened = block_on(reopened.build()).unwrap();
		let text = block_on(reopened.read(async || Workspace::read_source(main)))
			.unwrap()
			.unwrap();
		assert_eq!(text.as_ref(), "let value = 2;");
	}
}
