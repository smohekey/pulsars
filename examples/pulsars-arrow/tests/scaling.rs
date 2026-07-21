//! Regression guard: the forking driver must parse a trivial LL(1) list in **linear** time.
//!
//! `doc = item*` normalizes to a right-recursive synthetic rule (`S = item S | ε`), so the parse
//! nests n deep. The shared-call pop fan-out used to graft each level's body delta onto the caller
//! by re-materializing the event suffix, which grew one element per level — O(n²) overall (a flat
//! 6 400-item list took ~1.5 s). The fix reuses the first (primary) caller's own event log on the
//! pop instead of re-copying it, restoring O(n). This test fails loudly if that regresses.
//!
//! It is a *timing ratio* test — quadratic work at 4× the input is ~16×, linear is ~4× — with a
//! generous threshold and min-of-runs to stay robust against a noisy machine. It deliberately does
//! not assert an absolute duration.

use pulsars_arrow::trivia::leading;

fn parse_items(n: usize) -> std::time::Duration {
	let table = leading::table();
	let src = "a ".repeat(n);
	// Best-of-five: the minimum is the run least perturbed by scheduling/allocation noise.
	let mut best = std::time::Duration::MAX;
	for _ in 0..5 {
		let t = std::time::Instant::now();
		let (tree, diagnostics) = pulsars_syntax::parse::<leading::Items, _, _>(
			&table,
			&src,
			leading::token_id,
			leading::rule_kind,
		);
		let elapsed = t.elapsed();
		assert_eq!(
			diagnostics.len(),
			0,
			"the list is well-formed — no diagnostics"
		);
		assert_eq!(tree.text(), src, "lossless round-trip");
		best = best.min(elapsed);
	}
	best
}

#[test]
fn a_flat_list_parses_in_linear_time() {
	let small = 2_000;
	let large = 8_000; // 4× the input

	// Warm up (first parse pays one-time table/allocator costs that would skew the ratio).
	let _ = parse_items(small);

	let t_small = parse_items(small);
	let t_large = parse_items(large);

	let ratio = t_large.as_secs_f64() / t_small.as_secs_f64();
	// Linear ⇒ ~4× for 4× the work; quadratic ⇒ ~16×. A threshold of 8 sits comfortably between,
	// leaving generous headroom for noise while still catching a return to quadratic behaviour.
	assert!(
		ratio < 8.0,
		"parsing 4× the items took {ratio:.1}× the time ({t_small:?} → {t_large:?}); \
		 the driver looks super-linear again (quadratic ≈ 16×, linear ≈ 4×)",
	);
}
