use std::error::Error;
use std::future::Future;
use std::marker::PhantomData;

use crate::{InputValue, OutputValue, QueryId};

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

/// Raw value produced by a successful resolver.
pub struct Output<O: OutputValue> {
	value: O,
}

impl<O: OutputValue> Output<O> {
	/// Constructs a successful raw output.
	#[must_use]
	pub fn new(value: O) -> Self {
		Self { value }
	}

	/// Borrows the raw produced value.
	#[must_use]
	pub fn get(&self) -> &O {
		&self.value
	}

	/// Consumes this wrapper and returns the raw produced value.
	#[must_use]
	pub fn into_inner(self) -> O {
		self.value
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
