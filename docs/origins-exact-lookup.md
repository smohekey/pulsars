# Exact origin lookup on `Origins`

**Crate/file:** `pulsars-hir` — `crates/pulsars-hir/src/provenance.rs`
**Base commit:** `fb5276083b303eacc76fd15a9aae87b48798adf6` (the rev the Excess consumer currently
pins). Should merge forward cleanly onto later pulsars work — the change is additive.
**Kind:** additive API + tests. No change to existing behaviour or content identity.

## Motivation

A downstream consumer (the Excess language) keys occurrence-specific semantic results — name
references, wildcard expansions, inferred types, definition lookups — by a **root-relative HIR
path** (`&[HirStep]`) into a lowered value, and reconstructs a source range for a diagnostic by
looking that path up in the value's `Origins` and resolving the resulting anchor through a
`SourceLocations` snapshot.

The existing `Origins::origin(&[HirStep]) -> &Origin` is **total**: for a path that is not exactly
recorded (a wrong field, an out-of-range index, an absent optional occurrence, or a path that runs
off the end of a leaf) it silently returns the *nearest recorded ancestor's* origin. That is the
right behaviour for best-effort provenance display, but it is wrong for a consumer that must
distinguish "this occurrence has its own recorded origin" from "only an ancestor does":

- A **malformed key** (a threading bug on the consumer's side) currently resolves to a plausible
  but wrong ancestor range, silently mislocating the diagnostic instead of surfacing the bug.
- The consumer wants a *loud* failure — `None` — for any path that is not exactly recorded, so a
  bug fails a test rather than shipping a subtly-wrong source location.

`origin()`'s totality cannot express this, and there is currently no other public accessor on
`Origins` that reveals whether a given path was exactly recorded.

## Required API

Add an **exact** lookup that never falls back to an ancestor:

```rust
impl Origins {
    /// Returns the origin recorded *exactly* at `path`, or `None` if none was.
    ///
    /// Unlike [`origin`], this does not fall back to an ancestor. It returns `Some` only when
    /// every step of `path` is present in the tree and the occurrence it names has its own
    /// recorded origin; any missing step — a wrong field, an out-of-range index, an absent
    /// optional occurrence, or a path continuing past a leaf — yields `None`.
    ///
    /// `origin_exact(&[])` returns the root origin (always present by construction).
    #[must_use]
    pub fn origin_exact(&self, path: &[HirStep]) -> Option<&Origin>;
}
```

Naming is yours to choose; the **semantics** above are the requirement. If a boolean
`is_recorded(&[HirStep]) -> bool` reads better in the codebase it is an acceptable substitute, but
returning `Option<&Origin>` is preferred because it composes with existing `Origin::anchors()`
usage without a second lookup.

## Reference implementation

Given the current internal shape (`Origins { root: Arc<OriginNode> }`,
`OriginNode { origin: Option<Origin>, children: Arc<[OriginEdge]> }`,
`OriginEdge { step: HirStep, child: Arc<OriginNode> }`, children sorted by `step`):

```rust
#[must_use]
pub fn origin_exact(&self, path: &[HirStep]) -> Option<&Origin> {
    let mut node = self.root.as_ref();
    for step in path {
        let index = node
            .children
            .binary_search_by_key(step, |edge| edge.step)
            .ok()?;
        node = node.children[index].child.as_ref();
    }
    node.origin.as_ref()
}
```

This mirrors `origin()`'s traversal but returns `None` on a missing step (rather than `break`ing to
the nearest ancestor), and returns the terminal node's `origin` directly (rather than the last
recorded ancestor).

## Required tests

Add unit tests (a natural companion to the existing
`sparse_lookup_uses_the_nearest_recorded_ancestor`), reusing that test's fixture shape — a child
origin recorded under one step below a root origin:

1. **Exact hit** — `origin_exact` at the recorded child's path returns the child's own origin
   (equal to what `origin` returns there).
2. **Unrecorded terminal step** — for a sibling step that was never recorded (e.g. the fixture's
   `HirStep::new(field, 3)` when only index `2` is recorded), `origin_exact` returns `None` where
   `origin` returns the root ancestor. This is the core contrast.
3. **Path past a leaf** — extending a recorded path by a further, unrecorded step
   (e.g. `[HirStep(field, 2), HirStep(field, 7)]`) returns `None` where `origin` returns the
   child's origin.
4. **Empty path** — `origin_exact(&[])` returns the root origin (`Some`).

## Constraints

- **Additive only.** `origin()`, `content_id()`, `hir_schema()`, `syntax_schema()`, and the
  `Origins`/`Origin`/`Lowered` content encodings must be untouched — this must not perturb any
  content identity.
- No new error type is needed; absence is expressed by `None`, consistent with `resolve`'s
  `Ok(None)` convention for an absent occurrence.

## How the consumer will use it (for context, not part of the requirement)

`HirPath::source_range` in `excess-hir` will switch from `origins.origin(path.steps())` to
`origins.origin_exact(path.steps())?`, so a diagnostic keyed by an unrecorded/malformed occurrence
returns `None` (no location) — caught by the consumer's source-driven semantics suite — instead of
silently pointing at an ancestor. The consumer will bump its pulsars pin to the commit that lands
this.
