use std::sync::atomic::{AtomicU64, Ordering};

/// One observational snapshot of compiler activity and retained process-local state.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CompilerStats {
	/// Cumulative activity since this compiler was constructed.
	pub activity: CompilerActivity,
	/// Current completed-memo retention.
	pub memo: MemoUsage,
	/// Current immutable artifact-content retention.
	pub content: ContentUsage,
	/// Current stable producer-recipe retention.
	pub recipes: RecipeUsage,
}

impl CompilerStats {
	/// Returns cumulative activity observed after `earlier`.
	///
	/// Current usage gauges are intentionally excluded because subtracting them
	/// does not describe cache activity. Every counter uses saturating
	/// subtraction, so an older or unrelated snapshot cannot underflow.
	#[must_use]
	pub fn since(&self, earlier: &Self) -> CompilerActivity {
		self.activity.since(&earlier.activity)
	}
}

/// Cumulative operational activity which does not affect compiler semantics.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CompilerActivity {
	/// Query-resolution path selection.
	pub resolution: ResolutionActivity,
	/// Completed-memo retention activity.
	pub memo: MemoActivity,
	/// Immutable content-allocation activity.
	pub content: ContentActivity,
	/// Durable artifact hydration activity.
	pub durable: DurableActivity,
}

impl CompilerActivity {
	fn since(&self, earlier: &Self) -> Self {
		Self {
			resolution: self.resolution.since(&earlier.resolution),
			memo: self.memo.since(&earlier.memo),
			content: self.content.since(&earlier.content),
			durable: self.durable.since(&earlier.durable),
		}
	}
}

/// Cumulative query-resolution path selection.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResolutionActivity {
	/// Typed invocation requests which entered the resolver engine.
	pub requests: u64,
	/// Requests satisfied by a completed memo in the current revision.
	pub local_reuses: u64,
	/// Followers which received the completed result of an in-flight leader.
	pub coalesced_completions: u64,
	/// Predecessor candidates whose dependencies began validation.
	pub predecessor_attempts: u64,
	/// Predecessor candidates which validated and were promoted.
	pub predecessor_reuses: u64,
	/// Eligible durable memo-candidate lookups.
	pub durable_attempts: u64,
	/// Durable candidates which were fully validated, hydrated, and committed.
	pub durable_reuses: u64,
	/// Calls into user-provided resolver code, including calls which failed.
	pub resolver_runs: u64,
}

impl ResolutionActivity {
	fn since(&self, earlier: &Self) -> Self {
		Self {
			requests: delta(self.requests, earlier.requests),
			local_reuses: delta(self.local_reuses, earlier.local_reuses),
			coalesced_completions: delta(self.coalesced_completions, earlier.coalesced_completions),
			predecessor_attempts: delta(self.predecessor_attempts, earlier.predecessor_attempts),
			predecessor_reuses: delta(self.predecessor_reuses, earlier.predecessor_reuses),
			durable_attempts: delta(self.durable_attempts, earlier.durable_attempts),
			durable_reuses: delta(self.durable_reuses, earlier.durable_reuses),
			resolver_runs: delta(self.resolver_runs, earlier.resolver_runs),
		}
	}
}

/// Cumulative completed-memo retention activity.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemoActivity {
	/// Completed memos admitted to the compiler-wide retention cache.
	pub admissions: u64,
	/// Least-recent memos evicted to admit another memo within budget.
	pub evictions: u64,
	/// Admissions rejected because retention is disabled or the memo exceeds the budget.
	pub rejected_admissions: u64,
	/// Retained entries removed when their process-local revision layer died.
	pub purged_entries: u64,
}

impl MemoActivity {
	fn since(&self, earlier: &Self) -> Self {
		Self {
			admissions: delta(self.admissions, earlier.admissions),
			evictions: delta(self.evictions, earlier.evictions),
			rejected_admissions: delta(self.rejected_admissions, earlier.rejected_admissions),
			purged_entries: delta(self.purged_entries, earlier.purged_entries),
		}
	}
}

/// Cumulative immutable content-allocation activity.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ContentActivity {
	/// Artifact commits which reused an equal live content allocation.
	pub interner_reuses: u64,
	/// New whole content allocations admitted through the weak interner.
	pub allocations: u64,
	/// Whole content allocations whose final strong owner was dropped.
	pub retired_allocations: u64,
	/// Dead weak content keys removed by later local commits.
	pub reclaimed_keys: u64,
}

impl ContentActivity {
	fn since(&self, earlier: &Self) -> Self {
		Self {
			interner_reuses: delta(self.interner_reuses, earlier.interner_reuses),
			allocations: delta(self.allocations, earlier.allocations),
			retired_allocations: delta(self.retired_allocations, earlier.retired_allocations),
			reclaimed_keys: delta(self.reclaimed_keys, earlier.reclaimed_keys),
		}
	}
}

/// Cumulative durable artifact hydration activity.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DurableActivity {
	/// Distinct encoded artifact records successfully loaded for durable candidates.
	pub record_loads: u64,
	/// Encoded artifact bytes successfully loaded for durable candidates.
	pub record_bytes: u64,
}

impl DurableActivity {
	fn since(&self, earlier: &Self) -> Self {
		Self {
			record_loads: delta(self.record_loads, earlier.record_loads),
			record_bytes: delta(self.record_bytes, earlier.record_bytes),
		}
	}
}

/// Current compiler-wide completed-memo retention.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemoUsage {
	/// Configured estimated-byte budget.
	pub budget_bytes: usize,
	/// Estimated bytes retained by completed memos.
	pub retained_bytes: usize,
	/// Number of retained completed memos.
	pub retained_entries: usize,
	/// Number of live process-local revision layers.
	pub live_layers: usize,
}

/// Current immutable artifact-content retention.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ContentUsage {
	/// Number of content addresses retained in the weak interner.
	pub indexed_keys: usize,
	/// Number of indexed addresses whose whole allocation is currently live.
	pub live_allocations: usize,
	/// Number of expired keys waiting for a later local commit to reclaim them.
	pub queued_reclamations: usize,
}

/// Current stable producer-recipe retention.
///
/// This is compiler-lifetime state, not an evictable cache. The counts may
/// grow monotonically as distinct query inputs and entity identities are seen.
/// Retention lets entity handles from older revisions pull their stable
/// producers later; dropping the compiler releases it.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecipeUsage {
	/// Number of stable typed invocation recipes retained by this compiler.
	pub invocations: usize,
	/// Number of stable entity-to-producer associations retained by this compiler.
	pub entity_producers: usize,
}

#[derive(Default)]
pub(crate) struct ActivityCounters {
	requests: AtomicU64,
	local_reuses: AtomicU64,
	coalesced_completions: AtomicU64,
	predecessor_attempts: AtomicU64,
	predecessor_reuses: AtomicU64,
	durable_attempts: AtomicU64,
	durable_reuses: AtomicU64,
	resolver_runs: AtomicU64,
	record_loads: AtomicU64,
	record_bytes: AtomicU64,
}

impl ActivityCounters {
	pub(crate) fn request(&self) {
		increment(&self.requests);
	}

	pub(crate) fn local_reuse(&self) {
		increment(&self.local_reuses);
	}

	pub(crate) fn coalesced_completion(&self) {
		increment(&self.coalesced_completions);
	}

	pub(crate) fn predecessor_attempt(&self) {
		increment(&self.predecessor_attempts);
	}

	pub(crate) fn predecessor_reuse(&self) {
		increment(&self.predecessor_reuses);
	}

	pub(crate) fn durable_attempt(&self) {
		increment(&self.durable_attempts);
	}

	pub(crate) fn durable_reuse(&self) {
		increment(&self.durable_reuses);
	}

	pub(crate) fn resolver_run(&self) {
		increment(&self.resolver_runs);
	}

	pub(crate) fn record_loaded(&self, bytes: usize) {
		increment(&self.record_loads);
		add(&self.record_bytes, u64::try_from(bytes).unwrap_or(u64::MAX));
	}

	pub(crate) fn snapshot(&self) -> (ResolutionActivity, DurableActivity) {
		(
			ResolutionActivity {
				requests: load(&self.requests),
				local_reuses: load(&self.local_reuses),
				coalesced_completions: load(&self.coalesced_completions),
				predecessor_attempts: load(&self.predecessor_attempts),
				predecessor_reuses: load(&self.predecessor_reuses),
				durable_attempts: load(&self.durable_attempts),
				durable_reuses: load(&self.durable_reuses),
				resolver_runs: load(&self.resolver_runs),
			},
			DurableActivity {
				record_loads: load(&self.record_loads),
				record_bytes: load(&self.record_bytes),
			},
		)
	}
}

fn increment(counter: &AtomicU64) {
	add(counter, 1);
}

fn add(counter: &AtomicU64, value: u64) {
	counter.fetch_add(value, Ordering::Relaxed);
}

fn load(counter: &AtomicU64) -> u64 {
	counter.load(Ordering::Relaxed)
}

const fn delta(current: u64, earlier: u64) -> u64 {
	current.saturating_sub(earlier)
}

#[cfg(test)]
mod tests {
	use super::{
		CompilerActivity, CompilerStats, ContentActivity, DurableActivity, MemoActivity,
		ResolutionActivity,
	};

	#[test]
	fn since_subtracts_only_cumulative_activity_without_underflowing() {
		let earlier = CompilerStats {
			activity: CompilerActivity {
				resolution: ResolutionActivity {
					requests: 5,
					local_reuses: 3,
					..ResolutionActivity::default()
				},
				memo: MemoActivity {
					admissions: 2,
					..MemoActivity::default()
				},
				content: ContentActivity {
					allocations: 4,
					..ContentActivity::default()
				},
				durable: DurableActivity {
					record_bytes: 20,
					..DurableActivity::default()
				},
			},
			memo: super::MemoUsage {
				retained_entries: 99,
				..super::MemoUsage::default()
			},
			..CompilerStats::default()
		};
		let current = CompilerStats {
			activity: CompilerActivity {
				resolution: ResolutionActivity {
					requests: 8,
					local_reuses: 2,
					..ResolutionActivity::default()
				},
				memo: MemoActivity {
					admissions: 7,
					..MemoActivity::default()
				},
				content: ContentActivity {
					allocations: 9,
					..ContentActivity::default()
				},
				durable: DurableActivity {
					record_bytes: 45,
					..DurableActivity::default()
				},
			},
			memo: super::MemoUsage {
				retained_entries: 1,
				..super::MemoUsage::default()
			},
			..CompilerStats::default()
		};

		let activity = current.since(&earlier);

		assert_eq!(activity.resolution.requests, 3);
		assert_eq!(activity.resolution.local_reuses, 0);
		assert_eq!(activity.memo.admissions, 5);
		assert_eq!(activity.content.allocations, 5);
		assert_eq!(activity.durable.record_bytes, 25);
	}
}
