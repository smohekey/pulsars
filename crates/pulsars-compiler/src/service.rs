use std::error::Error;
use std::marker::PhantomData;

use thiserror::Error;

use crate::{PersistableValue, ResolveError, ServiceId, ValueId, ValueIdentity, WeakCompiler};

/// Stable typed key for one fine-grained service observation.
pub trait DependencyKey: ValueIdentity + Clone + Send + Sync + 'static {}

/// Failure while reading a typed service through the ambient revision scope.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServiceAccessError {
	/// No matching runtime service or revision-state slot is configured.
	#[error("compiler service {0} is not configured")]
	MissingService(ServiceId),

	/// The stored state did not match its registered concrete Rust type.
	#[error("revision state for compiler service {0} has an incompatible Rust type")]
	StateTypeMismatch(ServiceId),

	/// The ambient compiler scope was unavailable or dependency capture failed.
	#[error(transparent)]
	Context(#[from] ResolveError),
}

/// Typed runtime service constructed with one immutable initial revision state.
pub trait Service: Send + Sync + Sized + 'static {
	/// Stable namespace for revisioned state and dependency observations.
	const SERVICE_ID: ServiceId;

	/// Inert configuration retained by [`crate::CompilerBuilder`] until build.
	type Config: Default + 'static;

	/// Immutable state snapshot associated with each compiler revision.
	type State: PersistableValue;

	/// Concrete service-construction error.
	type Error: Error + Send + Sync + 'static;

	/// Constructs runtime logic and the initial revision state.
	fn create(
		config: Self::Config,
		compiler: WeakCompiler,
	) -> Result<(Self, Self::State), Self::Error>;
}

/// Service-defined capability for changing one candidate state snapshot.
pub trait MutableService: Service {
	/// Service-specific update facade exposed inside [`crate::Mutation::update`].
	type Update<'a>
	where
		Self: 'a;

	/// Constructs the service-specific facade over one private state candidate.
	fn update<'a>(
		&'a self,
		state: &'a mut Self::State,
		observations: Observations<'a, Self>,
	) -> Self::Update<'a>;
}

/// Scoped capability for recording observations affected by a service update.
pub struct Observations<'a, S: Service> {
	invalidations: &'a mut Vec<ValueId>,
	reset: &'a mut bool,
	marker: PhantomData<fn() -> S>,
}

impl<'a, S: Service> Observations<'a, S> {
	pub(crate) fn new(invalidations: &'a mut Vec<ValueId>, reset: &'a mut bool) -> Self {
		Self {
			invalidations,
			reset,
			marker: PhantomData,
		}
	}

	/// Invalidates one typed dependency key unless the whole namespace is already reset.
	pub fn invalidate<K: DependencyKey>(&mut self, key: K) {
		if !*self.reset {
			self.invalidations.push(key.value_id());
		}
	}

	/// Invalidates the service's complete observation namespace.
	pub fn reset(&mut self) {
		*self.reset = true;
		self.invalidations.clear();
	}
}
