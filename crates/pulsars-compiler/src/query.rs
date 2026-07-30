use std::error::Error;
use std::future::Future;
use std::marker::PhantomData;

use crate::{InputValue, OutputMaterializer, OutputValue, QueryId, ResolveError};

mod sealed {
	pub trait QueryShape {}
}

/// Static description of one exact invocable query shape.
///
/// The initial framework seals this contract to [`Query`].
pub trait QueryShape: sealed::QueryShape + Send + Sync + 'static {
	/// Durable routing identity derived from input and output shapes.
	const QUERY_ID: QueryId;

	/// Accepted input value shape.
	type Input: InputValue;

	/// Produced output value shape.
	type Output: OutputValue;
}

/// Exact query descriptor keyed by both input and output shape.
pub struct Query<I: InputValue, O: OutputValue>(PhantomData<fn(I) -> O>);

impl<I: InputValue, O: OutputValue> sealed::QueryShape for Query<I, O> {}

impl<I: InputValue, O: OutputValue> QueryShape for Query<I, O> {
	const QUERY_ID: QueryId = QueryId::of(I::SHAPE_ID, O::SHAPE_ID);
	type Input = I;
	type Output = O;
}

/// Resolved parameter supplied to one resolver invocation.
pub struct Input<I: InputValue> {
	resolved: I::Resolved,
}

impl<I: InputValue> Input<I> {
	/// Constructs a resolved input.
	#[must_use]
	pub fn new(resolved: I::Resolved) -> Self {
		Self { resolved }
	}

	/// Borrows the complete resolved input representation.
	#[must_use]
	pub fn get(&self) -> &I::Resolved {
		&self.resolved
	}

	/// Consumes this wrapper and returns its resolved representation.
	#[must_use]
	pub fn into_inner(self) -> I::Resolved {
		self.resolved
	}
}

/// Produced or forwarded value returned by a successful resolver.
pub struct Output<O: OutputValue> {
	value: OutputState<O>,
}

enum OutputState<O: OutputValue> {
	Produced(O),
	Forwarded(O::Resolved),
}

impl<O: OutputValue> Output<O> {
	/// Constructs an output which this resolver will materialize and own.
	#[must_use]
	pub fn new(value: O) -> Self {
		Self {
			value: OutputState::Produced(value),
		}
	}

	/// Forwards an already-resolved output without assigning new entity identities.
	///
	/// Any entity handles contained in `value` remain owned by their original
	/// producer. Forwarding does not itself resolve or load them. A value
	/// obtained from [`crate::invoke`] has its nested dependency recorded there;
	/// a value received through [`Input`] already contributes to the current
	/// invocation identity.
	#[must_use]
	pub fn forward(value: O::Resolved) -> Self {
		Self {
			value: OutputState::Forwarded(value),
		}
	}

	/// Borrows the raw value when this resolver produced it directly.
	#[must_use]
	pub fn as_produced(&self) -> Option<&O> {
		match &self.value {
			OutputState::Produced(value) => Some(value),
			OutputState::Forwarded(_) => None,
		}
	}

	/// Borrows the resolved value when this resolver forwards an existing result.
	#[must_use]
	pub fn as_forwarded(&self) -> Option<&O::Resolved> {
		match &self.value {
			OutputState::Produced(_) => None,
			OutputState::Forwarded(value) => Some(value),
		}
	}

	pub(crate) fn materialize(
		self,
		materializer: &mut OutputMaterializer<'_>,
	) -> Result<O::Resolved, ResolveError> {
		match self.value {
			OutputState::Produced(value) => value.materialize(materializer),
			OutputState::Forwarded(value) => Ok(value),
		}
	}
}

/// Fallible implementation of one exact query shape.
pub trait Resolver<Q: QueryShape>: Send + Sync + 'static {
	/// Concrete error produced by this resolver implementation.
	type Error: Error + Send + Sync + 'static;

	/// Sendable future returned by this resolver.
	type Future: Future<Output = Result<Output<Q::Output>, Self::Error>> + Send + 'static;

	/// Resolves one invocation.
	fn resolve(&self, input: Input<Q::Input>) -> Self::Future;
}

impl<F, Fut, I, O, E> Resolver<Query<I, O>> for F
where
	I: InputValue,
	O: OutputValue,
	E: Error + Send + Sync + 'static,
	F: Fn(Input<I>) -> Fut + Send + Sync + 'static,
	Fut: Future<Output = Result<Output<O>, E>> + Send + 'static,
{
	type Error = E;
	type Future = Fut;

	fn resolve(&self, input: Input<I>) -> Self::Future {
		self(input)
	}
}
