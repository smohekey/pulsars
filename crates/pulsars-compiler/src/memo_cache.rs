use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{MemoActivity, MemoUsage};

pub(crate) const DEFAULT_MEMO_BUDGET: usize = 64 * 1024 * 1024;

/// Estimated index and recency bookkeeping retained beside one cached value.
pub(crate) fn entry_overhead<K, V>() -> usize {
	std::mem::size_of::<EntryKey<K>>()
		.saturating_add(std::mem::size_of::<Entry<K, V>>().saturating_sub(std::mem::size_of::<V>()))
		.saturating_add(std::mem::size_of::<K>())
}

/// Compiler-wide weighted LRU partitioned by process-local revision layers.
pub(crate) struct MemoCache<K, V> {
	budget: usize,
	state: Mutex<CacheState<K, V>>,
}

impl<K, V> MemoCache<K, V>
where
	K: Copy + Eq + Hash,
{
	pub(crate) fn new(budget: usize) -> Self {
		Self {
			budget,
			state: Mutex::new(CacheState::default()),
		}
	}

	pub(crate) fn layer(self: &Arc<Self>) -> MemoLayer<K, V> {
		let id = {
			let mut state = lock(&self.state);
			let id = LayerId(state.next_layer);
			state.next_layer = state
				.next_layer
				.checked_add(1)
				.expect("process-local memo layer identity exhausted");
			state.layers.insert(id, HashSet::new());
			id
		};
		MemoLayer {
			cache: self.clone(),
			id,
		}
	}

	#[cfg(test)]
	pub(crate) const fn budget(&self) -> usize {
		self.budget
	}

	pub(crate) fn stats(&self) -> (MemoActivity, MemoUsage) {
		let state = lock(&self.state);
		(
			state.activity,
			MemoUsage {
				budget_bytes: self.budget,
				retained_bytes: state.weight,
				retained_entries: state.entries.len(),
				live_layers: state.layers.len(),
			},
		)
	}
}

struct CacheState<K, V> {
	next_layer: u64,
	entries: HashMap<EntryKey<K>, Entry<K, V>>,
	layers: HashMap<LayerId, HashSet<K>>,
	lru: Option<EntryKey<K>>,
	mru: Option<EntryKey<K>>,
	weight: usize,
	activity: MemoActivity,
}

impl<K, V> Default for CacheState<K, V> {
	fn default() -> Self {
		Self {
			next_layer: 0,
			entries: HashMap::new(),
			layers: HashMap::new(),
			lru: None,
			mru: None,
			weight: 0,
			activity: MemoActivity::default(),
		}
	}
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct LayerId(u64);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct EntryKey<K> {
	layer: LayerId,
	key: K,
}

struct Entry<K, V> {
	value: V,
	weight: usize,
	older: Option<EntryKey<K>>,
	newer: Option<EntryKey<K>>,
}

impl<K, V> CacheState<K, V>
where
	K: Copy + Eq + Hash,
{
	fn touch(&mut self, key: EntryKey<K>) {
		if self.mru == Some(key) {
			return;
		}
		self.detach(key);
		self.attach_mru(key);
	}

	fn insert(&mut self, key: EntryKey<K>, value: V, weight: usize) {
		debug_assert!(!self.entries.contains_key(&key));
		self.entries.insert(
			key,
			Entry {
				value,
				weight,
				older: None,
				newer: None,
			},
		);
		self
			.layers
			.get_mut(&key.layer)
			.expect("a live memo layer remains registered")
			.insert(key.key);
		self.weight = self.weight.saturating_add(weight);
		self.attach_mru(key);
	}

	fn remove(&mut self, key: EntryKey<K>) -> Option<V> {
		if !self.entries.contains_key(&key) {
			return None;
		}
		self.detach(key);
		let entry = self
			.entries
			.remove(&key)
			.expect("an attached memo entry remains present");
		self.weight = self.weight.saturating_sub(entry.weight);
		if let Some(layer) = self.layers.get_mut(&key.layer) {
			layer.remove(&key.key);
		}
		Some(entry.value)
	}

	fn detach(&mut self, key: EntryKey<K>) {
		let (older, newer) = {
			let entry = self
				.entries
				.get(&key)
				.expect("a linked memo entry remains present");
			(entry.older, entry.newer)
		};
		match older {
			Some(older) => {
				self
					.entries
					.get_mut(&older)
					.expect("an older memo link remains present")
					.newer = newer;
			}
			None => self.lru = newer,
		}
		match newer {
			Some(newer) => {
				self
					.entries
					.get_mut(&newer)
					.expect("a newer memo link remains present")
					.older = older;
			}
			None => self.mru = older,
		}
		let entry = self
			.entries
			.get_mut(&key)
			.expect("a detached memo entry remains present");
		entry.older = None;
		entry.newer = None;
	}

	fn attach_mru(&mut self, key: EntryKey<K>) {
		if let Some(mru) = self.mru {
			self
				.entries
				.get_mut(&mru)
				.expect("the most-recent memo remains present")
				.newer = Some(key);
		} else {
			self.lru = Some(key);
		}
		let entry = self
			.entries
			.get_mut(&key)
			.expect("an attached memo entry remains present");
		entry.older = self.mru;
		entry.newer = None;
		self.mru = Some(key);
	}

	fn evict_for(&mut self, incoming: usize, budget: usize) {
		let retained = budget - incoming;
		while self.weight > retained {
			let lru = self
				.lru
				.expect("weight above the retained allowance has a least-recent entry");
			self.remove(lru);
			self.activity.evictions = self.activity.evictions.saturating_add(1);
		}
	}

	fn remove_layer(&mut self, layer: LayerId) {
		let Some(keys) = self.layers.remove(&layer) else {
			return;
		};
		self.activity.purged_entries = self
			.activity
			.purged_entries
			.saturating_add(u64::try_from(keys.len()).unwrap_or(u64::MAX));
		for key in keys {
			self.remove(EntryKey { layer, key });
		}
	}
}

/// One process-local revision layer registered with the global cache.
pub(crate) struct MemoLayer<K, V>
where
	K: Copy + Eq + Hash,
{
	cache: Arc<MemoCache<K, V>>,
	id: LayerId,
}

impl<K, V> MemoLayer<K, V>
where
	K: Copy + Eq + Hash,
	V: Clone,
{
	pub(crate) fn sibling(&self) -> Self {
		self.cache.layer()
	}

	pub(crate) fn get_if(&self, key: K, predicate: impl FnOnce(&V) -> bool) -> Option<V> {
		self.find_if(key, predicate, true)
	}

	pub(crate) fn peek_if(&self, key: K, predicate: impl FnOnce(&V) -> bool) -> Option<V> {
		self.find_if(key, predicate, false)
	}

	fn find_if(&self, key: K, predicate: impl FnOnce(&V) -> bool, touch: bool) -> Option<V> {
		let key = EntryKey {
			layer: self.id,
			key,
		};
		let mut state = lock(&self.cache.state);
		let value = state
			.entries
			.get(&key)
			.filter(|entry| predicate(&entry.value))?
			.value
			.clone();
		if touch {
			state.touch(key);
		}
		Some(value)
	}

	pub(crate) fn write(&self, key: K) -> MemoWrite<'_, K, V> {
		MemoWrite {
			budget: self.cache.budget,
			key: EntryKey {
				layer: self.id,
				key,
			},
			state: lock(&self.cache.state),
		}
	}
}

impl<K, V> Drop for MemoLayer<K, V>
where
	K: Copy + Eq + Hash,
{
	fn drop(&mut self) {
		lock(&self.cache.state).remove_layer(self.id);
	}
}

/// Exclusive access to one memo entry while a synchronous local commit settles.
pub(crate) struct MemoWrite<'a, K, V>
where
	K: Copy + Eq + Hash,
{
	budget: usize,
	key: EntryKey<K>,
	state: MutexGuard<'a, CacheState<K, V>>,
}

impl<K, V> MemoWrite<'_, K, V>
where
	K: Copy + Eq + Hash,
{
	pub(crate) fn existing(&self) -> Option<&V> {
		self.state.entries.get(&self.key).map(|entry| &entry.value)
	}

	pub(crate) fn touch(mut self) {
		self.state.touch(self.key);
	}

	pub(crate) fn insert(mut self, value: V, weight: usize) {
		debug_assert!(self.existing().is_none());
		if self.budget == 0 || weight > self.budget {
			self.state.activity.rejected_admissions =
				self.state.activity.rejected_admissions.saturating_add(1);
			return;
		}
		self.state.evict_for(weight, self.budget);
		self.state.insert(self.key, value, weight);
		self.state.activity.admissions = self.state.activity.admissions.saturating_add(1);
	}
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::MemoCache;

	fn insert(layer: &super::MemoLayer<u8, Arc<str>>, key: u8, value: &str, weight: usize) {
		layer.write(key).insert(Arc::from(value), weight);
	}

	#[test]
	fn exact_hits_refresh_recency_but_peeks_do_not() {
		let cache = Arc::new(MemoCache::new(2));
		let layer = cache.layer();
		insert(&layer, 1, "one", 1);
		insert(&layer, 2, "two", 1);
		assert_eq!(layer.get_if(1, |_| true).as_deref(), Some("one"));
		assert_eq!(layer.peek_if(2, |_| true).as_deref(), Some("two"));

		insert(&layer, 3, "three", 1);

		assert_eq!(layer.peek_if(1, |_| true).as_deref(), Some("one"));
		assert!(layer.peek_if(2, |_| true).is_none());
		assert_eq!(layer.peek_if(3, |_| true).as_deref(), Some("three"));
	}

	#[test]
	fn touching_an_existing_write_refreshes_recency() {
		let cache = Arc::new(MemoCache::new(2));
		let layer = cache.layer();
		insert(&layer, 1, "one", 1);
		insert(&layer, 2, "two", 1);
		assert!(layer.write(1).existing().is_some());
		layer.write(1).touch();

		insert(&layer, 3, "three", 1);

		assert!(layer.peek_if(1, |_| true).is_some());
		assert!(layer.peek_if(2, |_| true).is_none());
	}

	#[test]
	fn an_oversized_entry_does_not_disturb_retained_entries() {
		let cache = Arc::new(MemoCache::new(2));
		let layer = cache.layer();
		insert(&layer, 1, "one", 1);
		insert(&layer, 2, "two", 1);

		insert(&layer, 3, "three", 3);

		assert!(layer.peek_if(1, |_| true).is_some());
		assert!(layer.peek_if(2, |_| true).is_some());
		assert!(layer.peek_if(3, |_| true).is_none());
	}

	#[test]
	fn zero_budget_retains_no_idle_entries() {
		let cache = Arc::new(MemoCache::new(0));
		let layer = cache.layer();

		insert(&layer, 1, "one", 0);

		assert!(layer.peek_if(1, |_| true).is_none());
	}

	#[test]
	fn layers_share_one_budget() {
		let cache = Arc::new(MemoCache::new(2));
		let first = cache.layer();
		let second = cache.layer();
		insert(&first, 1, "first", 1);
		insert(&second, 1, "second", 1);
		insert(&second, 2, "newest", 1);

		assert!(first.peek_if(1, |_| true).is_none());
		assert!(second.peek_if(1, |_| true).is_some());
		assert!(second.peek_if(2, |_| true).is_some());
	}

	#[test]
	fn stats_distinguish_admission_eviction_rejection_and_layer_purge() {
		let cache = Arc::new(MemoCache::new(2));
		let first = cache.layer();
		let second = cache.layer();
		insert(&first, 1, "first", 1);
		insert(&second, 1, "second", 1);
		insert(&second, 2, "newest", 1);
		insert(&second, 3, "oversized", 3);

		let (activity, usage) = cache.stats();
		assert_eq!(activity.admissions, 3);
		assert_eq!(activity.evictions, 1);
		assert_eq!(activity.rejected_admissions, 1);
		assert_eq!(activity.purged_entries, 0);
		assert_eq!(usage.budget_bytes, 2);
		assert_eq!(usage.retained_bytes, 2);
		assert_eq!(usage.retained_entries, 2);
		assert_eq!(usage.live_layers, 2);

		drop(second);
		let (activity, usage) = cache.stats();
		assert_eq!(activity.purged_entries, 2);
		assert_eq!(usage.retained_bytes, 0);
		assert_eq!(usage.retained_entries, 0);
		assert_eq!(usage.live_layers, 1);
	}

	#[test]
	fn dropping_a_layer_purges_only_its_entries_while_active_clones_survive() {
		let cache = Arc::new(MemoCache::new(3));
		let first = cache.layer();
		let second = cache.layer();
		insert(&first, 1, "first", 1);
		insert(&second, 1, "second", 1);
		let active = second
			.get_if(1, |_| true)
			.expect("second layer entry should remain");
		drop(second);

		assert_eq!(active.as_ref(), "second");
		assert_eq!(first.peek_if(1, |_| true).as_deref(), Some("first"));
		assert_eq!(lock(&cache.state).entries.len(), 1);
	}

	fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
		mutex
			.lock()
			.unwrap_or_else(std::sync::PoisonError::into_inner)
	}
}
