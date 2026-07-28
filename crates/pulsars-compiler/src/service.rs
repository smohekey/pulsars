use std::error::Error;

use crate::WeakCompiler;

/// Typed runtime service constructed with one immutable initial revision state.
pub trait Service: Send + Sync + Sized + 'static {
	/// Inert configuration retained by [`crate::CompilerBuilder`] until build.
	type Config: Default + 'static;

	/// Immutable state snapshot associated with each compiler revision.
	type State: Clone + Send + Sync + 'static;

	/// Concrete service-construction error.
	type Error: Error + Send + Sync + 'static;

	/// Constructs runtime logic and the initial revision state.
	fn create(
		config: Self::Config,
		compiler: WeakCompiler,
	) -> Result<(Self, Self::State), Self::Error>;
}
