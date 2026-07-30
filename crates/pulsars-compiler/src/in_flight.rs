use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::mem;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

/// Revision-local ownership of one in-flight computation.
pub(crate) enum Claim<K, T>
where
	K: Copy + Eq + Hash,
	T: Clone,
{
	Leader(Leader<K, T>),
	Follower(Follower<T>),
}

/// Result observed by a caller following another computation.
pub(crate) enum Followed<T> {
	Completed(T),
	Abandoned,
}

/// Runtime-neutral registry for sharing concurrent computations by identity.
pub(crate) struct InFlightTable<K, T> {
	entries: Arc<Mutex<HashMap<K, Arc<Entry<T>>>>>,
}

impl<K, T> Default for InFlightTable<K, T> {
	fn default() -> Self {
		Self {
			entries: Arc::new(Mutex::new(HashMap::new())),
		}
	}
}

impl<K, T> InFlightTable<K, T>
where
	K: Copy + Eq + Hash,
	T: Clone,
{
	pub(crate) fn claim(&self, key: K) -> Claim<K, T> {
		let mut entries = lock(&self.entries);
		if let Some(entry) = entries.get(&key) {
			return Claim::Follower(Follower {
				entry: entry.clone(),
				token: Arc::new(WaiterToken),
				finished: false,
			});
		}

		let entry = Arc::new(Entry {
			state: Mutex::new(EntryState::Running(Vec::new())),
		});
		entries.insert(key, entry.clone());
		Claim::Leader(Leader {
			entries: self.entries.clone(),
			key,
			entry,
			finished: false,
		})
	}
}

struct Entry<T> {
	state: Mutex<EntryState<T>>,
}

enum EntryState<T> {
	Running(Vec<Waiter>),
	Completed(T),
	Abandoned,
}

struct Waiter {
	token: Arc<WaiterToken>,
	waker: Waker,
}

struct WaiterToken;

/// Ownership of the computation represented by one table entry.
pub(crate) struct Leader<K, T>
where
	K: Copy + Eq + Hash,
	T: Clone,
{
	entries: Arc<Mutex<HashMap<K, Arc<Entry<T>>>>>,
	key: K,
	entry: Arc<Entry<T>>,
	finished: bool,
}

impl<K, T> Leader<K, T>
where
	K: Copy + Eq + Hash,
	T: Clone,
{
	/// Returns the computation identity exclusively owned by this leader.
	pub(crate) const fn key(&self) -> K {
		self.key
	}

	/// Publishes one result to existing followers and releases the table entry.
	pub(crate) fn complete(mut self, result: T) {
		let waiters = {
			let mut state = lock(&self.entry.state);
			match mem::replace(&mut *state, EntryState::Completed(result)) {
				EntryState::Running(waiters) => waiters,
				EntryState::Completed(_) | EntryState::Abandoned => {
					unreachable!("an in-flight leader can only finish once")
				}
			}
		};
		self.remove_entry();
		self.finished = true;
		wake(waiters);
	}

	fn remove_entry(&self) {
		let mut entries = lock(&self.entries);
		let matches = entries
			.get(&self.key)
			.is_some_and(|entry| Arc::ptr_eq(entry, &self.entry));
		if matches {
			entries.remove(&self.key);
		}
	}
}

impl<K, T> Drop for Leader<K, T>
where
	K: Copy + Eq + Hash,
	T: Clone,
{
	fn drop(&mut self) {
		if self.finished {
			return;
		}

		let waiters = {
			let mut state = lock(&self.entry.state);
			match mem::replace(&mut *state, EntryState::Abandoned) {
				EntryState::Running(waiters) => waiters,
				EntryState::Completed(_) | EntryState::Abandoned => Vec::new(),
			}
		};
		self.remove_entry();
		wake(waiters);
	}
}

/// Waits for the current leader without owning or extending its computation.
pub(crate) struct Follower<T> {
	entry: Arc<Entry<T>>,
	token: Arc<WaiterToken>,
	finished: bool,
}

impl<T: Clone> Future for Follower<T> {
	type Output = Followed<T>;

	fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
		assert!(
			!self.finished,
			"completed in-flight follower was polled again"
		);
		let outcome = {
			let mut state = lock(&self.entry.state);
			match &mut *state {
				EntryState::Running(waiters) => {
					match waiters
						.iter_mut()
						.find(|waiter| Arc::ptr_eq(&waiter.token, &self.token))
					{
						Some(waiter) if !waiter.waker.will_wake(context.waker()) => {
							waiter.waker = context.waker().clone();
						}
						Some(_) => {}
						None => waiters.push(Waiter {
							token: self.token.clone(),
							waker: context.waker().clone(),
						}),
					}
					None
				}
				EntryState::Completed(result) => Some(Followed::Completed(result.clone())),
				EntryState::Abandoned => Some(Followed::Abandoned),
			}
		};

		match outcome {
			Some(outcome) => {
				self.finished = true;
				Poll::Ready(outcome)
			}
			None => Poll::Pending,
		}
	}
}

impl<T> Drop for Follower<T> {
	fn drop(&mut self) {
		if self.finished {
			return;
		}
		let mut state = lock(&self.entry.state);
		let EntryState::Running(waiters) = &mut *state else {
			return;
		};
		if let Some(position) = waiters
			.iter()
			.position(|waiter| Arc::ptr_eq(&waiter.token, &self.token))
		{
			waiters.swap_remove(position);
		}
	}
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wake(waiters: Vec<Waiter>) {
	for waiter in waiters {
		waiter.waker.wake();
	}
}

#[cfg(test)]
mod tests {
	use std::future::Future;
	use std::pin::pin;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::sync::Arc;
	use std::task::{Context, Poll, Wake, Waker};

	use super::{Claim, Followed, InFlightTable};

	#[derive(Default)]
	struct WakeCount(AtomicUsize);

	impl Wake for WakeCount {
		fn wake(self: Arc<Self>) {
			self.0.fetch_add(1, Ordering::SeqCst);
		}
	}

	fn poll<F: Future>(future: std::pin::Pin<&mut F>, counter: &Arc<WakeCount>) -> Poll<F::Output> {
		let waker = Waker::from(counter.clone());
		future.poll(&mut Context::from_waker(&waker))
	}

	#[test]
	fn followers_share_the_leaders_result() {
		let table = InFlightTable::<u8, Result<u8, &'static str>>::default();
		let Claim::Leader(leader) = table.claim(1) else {
			panic!("first claim should lead");
		};
		let Claim::Follower(follower) = table.claim(1) else {
			panic!("second claim should follow");
		};
		let counter = Arc::new(WakeCount::default());
		let mut follower = pin!(follower);
		assert!(poll(follower.as_mut(), &counter).is_pending());

		leader.complete(Ok(7));

		assert_eq!(counter.0.load(Ordering::SeqCst), 1);
		assert!(matches!(
			poll(follower.as_mut(), &counter),
			Poll::Ready(Followed::Completed(Ok(7)))
		));
		assert!(matches!(table.claim(1), Claim::Leader(_)));
	}

	#[test]
	fn abandoning_a_leader_wakes_followers_and_allows_reclaiming() {
		let table = InFlightTable::<u8, u8>::default();
		let Claim::Leader(leader) = table.claim(1) else {
			panic!("first claim should lead");
		};
		let Claim::Follower(follower) = table.claim(1) else {
			panic!("second claim should follow");
		};
		let counter = Arc::new(WakeCount::default());
		let mut follower = pin!(follower);
		assert!(poll(follower.as_mut(), &counter).is_pending());

		drop(leader);

		assert_eq!(counter.0.load(Ordering::SeqCst), 1);
		assert!(matches!(
			poll(follower.as_mut(), &counter),
			Poll::Ready(Followed::Abandoned)
		));
		assert!(matches!(table.claim(1), Claim::Leader(_)));
	}

	#[test]
	fn cancelling_a_follower_does_not_disturb_the_leader_or_other_followers() {
		let table = InFlightTable::<u8, u8>::default();
		let Claim::Leader(leader) = table.claim(1) else {
			panic!("first claim should lead");
		};
		let Claim::Follower(cancelled) = table.claim(1) else {
			panic!("second claim should follow");
		};
		let Claim::Follower(survivor) = table.claim(1) else {
			panic!("third claim should follow");
		};
		let counter = Arc::new(WakeCount::default());
		let mut cancelled = Box::pin(cancelled);
		let mut survivor = pin!(survivor);
		assert!(poll(cancelled.as_mut(), &counter).is_pending());
		assert!(poll(survivor.as_mut(), &counter).is_pending());

		drop(cancelled);
		leader.complete(7);

		assert_eq!(counter.0.load(Ordering::SeqCst), 1);
		assert!(matches!(
			poll(survivor.as_mut(), &counter),
			Poll::Ready(Followed::Completed(7))
		));
	}

	#[test]
	fn tables_scope_identical_keys_independently() {
		let first = InFlightTable::<u8, u8>::default();
		let second = InFlightTable::<u8, u8>::default();

		assert!(matches!(first.claim(1), Claim::Leader(_)));
		assert!(matches!(second.claim(1), Claim::Leader(_)));
	}
}
