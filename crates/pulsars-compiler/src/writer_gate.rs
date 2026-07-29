use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// Runtime-neutral asynchronous exclusion for compiler writers.
#[derive(Default)]
pub(crate) struct WriterGate {
	state: Mutex<WriterState>,
}

#[derive(Default)]
struct WriterState {
	held: bool,
	waiters: VecDeque<Waiter>,
}

struct Waiter {
	token: Arc<WaiterToken>,
	waker: Waker,
}

struct WaiterToken;

impl WriterGate {
	pub(crate) fn acquire(&self) -> AcquireWriter<'_> {
		AcquireWriter {
			gate: self,
			token: Arc::new(WaiterToken),
			acquired: false,
		}
	}

	fn state(&self) -> std::sync::MutexGuard<'_, WriterState> {
		self
			.state
			.lock()
			.unwrap_or_else(std::sync::PoisonError::into_inner)
	}
}

/// Future which queues for one [`WriterPermit`].
pub(crate) struct AcquireWriter<'a> {
	gate: &'a WriterGate,
	token: Arc<WaiterToken>,
	acquired: bool,
}

impl<'a> Future for AcquireWriter<'a> {
	type Output = WriterPermit<'a>;

	fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
		assert!(
			!self.acquired,
			"completed writer acquisition was polled again"
		);
		let mut state = self.gate.state();
		let position = state
			.waiters
			.iter()
			.position(|waiter| Arc::ptr_eq(&waiter.token, &self.token));

		let may_acquire = match position {
			Some(0) => !state.held,
			None => !state.held && state.waiters.is_empty(),
			Some(_) => false,
		};
		if may_acquire {
			if position == Some(0) {
				state.waiters.pop_front();
			}
			state.held = true;
			drop(state);
			self.acquired = true;
			return Poll::Ready(WriterPermit { gate: self.gate });
		}

		match position {
			Some(position) => {
				let waiter = &mut state.waiters[position];
				if !waiter.waker.will_wake(context.waker()) {
					waiter.waker = context.waker().clone();
				}
			}
			None => state.waiters.push_back(Waiter {
				token: self.token.clone(),
				waker: context.waker().clone(),
			}),
		}
		Poll::Pending
	}
}

impl Drop for AcquireWriter<'_> {
	fn drop(&mut self) {
		if self.acquired {
			return;
		}
		let wake = {
			let mut state = self.gate.state();
			let Some(position) = state
				.waiters
				.iter()
				.position(|waiter| Arc::ptr_eq(&waiter.token, &self.token))
			else {
				return;
			};
			state.waiters.remove(position);
			(position == 0 && !state.held)
				.then(|| state.waiters.front().map(|waiter| waiter.waker.clone()))
				.flatten()
		};
		if let Some(waker) = wake {
			waker.wake();
		}
	}
}

/// Logical writer ownership which may cross asynchronous suspension points.
pub(crate) struct WriterPermit<'a> {
	gate: &'a WriterGate,
}

impl Drop for WriterPermit<'_> {
	fn drop(&mut self) {
		let wake = {
			let mut state = self.gate.state();
			debug_assert!(state.held, "writer permit releases a held gate");
			state.held = false;
			state.waiters.front().map(|waiter| waiter.waker.clone())
		};
		if let Some(waker) = wake {
			waker.wake();
		}
	}
}

#[cfg(test)]
mod tests {
	use std::future::Future;
	use std::pin::{pin, Pin};
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::sync::Arc;
	use std::task::{Context, Poll, Wake, Waker};

	use super::WriterGate;

	#[derive(Default)]
	struct WakeCount(AtomicUsize);

	impl Wake for WakeCount {
		fn wake(self: Arc<Self>) {
			self.0.fetch_add(1, Ordering::SeqCst);
		}
	}

	fn poll<F: Future>(future: Pin<&mut F>, counter: &Arc<WakeCount>) -> Poll<F::Output> {
		let waker = Waker::from(counter.clone());
		future.poll(&mut Context::from_waker(&waker))
	}

	fn assert_send<T: Send>(_: &T) {}

	#[test]
	fn acquisition_and_permit_are_send() {
		let gate = WriterGate::default();
		let mut acquire = pin!(gate.acquire());
		assert_send(&acquire);
		let counter = Arc::new(WakeCount::default());
		let permit = match poll(acquire.as_mut(), &counter) {
			Poll::Ready(permit) => permit,
			Poll::Pending => panic!("an empty gate should be acquired immediately"),
		};
		assert_send(&permit);
	}

	#[test]
	fn queued_writers_acquire_in_fifo_order() {
		let gate = WriterGate::default();
		let counter = Arc::new(WakeCount::default());
		let mut first = pin!(gate.acquire());
		let first = match poll(first.as_mut(), &counter) {
			Poll::Ready(permit) => permit,
			Poll::Pending => panic!("first writer should acquire"),
		};
		let mut second = pin!(gate.acquire());
		let mut third = pin!(gate.acquire());
		assert!(poll(second.as_mut(), &counter).is_pending());
		assert!(poll(third.as_mut(), &counter).is_pending());

		drop(first);
		assert_eq!(counter.0.load(Ordering::SeqCst), 1);
		assert!(poll(third.as_mut(), &counter).is_pending());
		let second = match poll(second.as_mut(), &counter) {
			Poll::Ready(permit) => permit,
			Poll::Pending => panic!("front writer should acquire"),
		};
		drop(second);
		let third = match poll(third.as_mut(), &counter) {
			Poll::Ready(permit) => permit,
			Poll::Pending => panic!("next writer should acquire"),
		};
		drop(third);
	}

	#[test]
	fn cancelling_the_front_waiter_wakes_its_successor() {
		let gate = WriterGate::default();
		let counter = Arc::new(WakeCount::default());
		let mut first = pin!(gate.acquire());
		let first = match poll(first.as_mut(), &counter) {
			Poll::Ready(permit) => permit,
			Poll::Pending => panic!("first writer should acquire"),
		};
		let mut cancelled = Box::pin(gate.acquire());
		let mut successor = Box::pin(gate.acquire());
		assert!(poll(cancelled.as_mut(), &counter).is_pending());
		assert!(poll(successor.as_mut(), &counter).is_pending());

		drop(first);
		assert_eq!(counter.0.load(Ordering::SeqCst), 1);
		drop(cancelled);
		assert_eq!(counter.0.load(Ordering::SeqCst), 2);
		assert!(poll(successor.as_mut(), &counter).is_ready());
	}
}
