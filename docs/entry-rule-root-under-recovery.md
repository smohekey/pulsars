# Resilient parse must keep the entry rule as the root under recovery

**Crate/file:** `pulsars-syntax` — the resilient parse driver (`crates/pulsars-syntax/src/driver.rs`),
and whatever constructs the root node from the driver's event stream.
**Base commit:** `29745dfae3eda1812973618da0a249ee1e77383e` (current `main` / the rev the Excess
consumer pins).
**Kind:** parser-recovery correctness fix + tests. Must not change trees for valid input (no
content-identity churn) and must preserve lossless recovery.

## Summary

When source begins with a token that cannot start the grammar's designated root rule, the resilient
parser emits a **synthetic `Error` root** that *contains* the real root-rule node as a child,
instead of producing the root-rule node as the root and recovering the offending tokens **inside**
it. This is asymmetric with trailing junk, which already recovers correctly inside the root-rule
node. It breaks totality for any consumer that casts the root to the entry rule's typed node.

## Evidence (Excess, whose root rule is `program`)

`language.root(program())` where `program = repeat(alt((newline, command)))` (a possibly-empty run
of commands). Parsing via `pulsars_syntax::parse::<Excess, _, _>(...)` and inspecting the root
cursor's `kind()` and children:

| input | root `kind()` | children | note |
|---|---|---|---|
| `let x 1` | `program` | `[command]` | valid |
| `` (empty) | `program` | `[]` | valid, empty root |
| `let x 1\n)` (**trailing** junk) | `program` | `[command, Newline, Error]` | **correct** — recovered inside root |
| `)` | **`Error`** | `[Error, program]` | **bug** — synthetic root wraps entry rule |
| `*` | **`Error`** | `[Error, program]` | **bug** |
| `) let x 1` | **`Error`** | `[Error, program]` | **bug** — the real `program` is a child |

Each diagnostic count is `1` in all recovery cases, so recovery *is* happening and is lossless — the
only defect is *where* the root-rule node ends up. In the leading-junk cases the entry rule was
parsed correctly; it was merely demoted under a synthetic `Error` root.

## Required behavior

Under recovery, the root node produced by a resilient parse must **always be the grammar's
designated root rule** (the rule passed to `Language::root(...)`). Tokens that appear before the
root rule can begin — like tokens that appear after it ends — must be recovered as error content
**inside** the root-rule node (e.g. leading `Error` token children), not by wrapping the root-rule
node in a synthetic `Error` parent.

Concretely, after the fix:

- `parse(")")` → root `kind()` == `"program"`, with the leading `)` present as an `Error` child
  inside it (mirroring how `let x 1\n)` already keeps a trailing `Error` child inside `program`).
- The same holds for `*`, `) let x 1`, and any input whose first significant token cannot start the
  root rule.
- Valid input and trailing-junk input are **unchanged** (identical trees, identical content ids).
- Diagnostics are still emitted for the recovered tokens (no regression in count or message).

## Design

Normalize the winning parser event stream immediately before replay for every requested
non-transparent rule. If its `Open(rule)` and matching `Close` already bound the complete stream,
return the stream unchanged. Otherwise, remove only those two entry-boundary events and reinsert
them at the beginning and end, preserving the order of all recovery, token, role, marker, and
diagnostic events between them. If recovery never expanded the entry rule, synthesize the balanced
entry boundaries around the complete stream.

The matching close is structural rather than simply the next `Close`: `Open`, `OpenError`, and
`OpenAtMarker` increase node depth, while `Close` decreases it. Marker, role, token, and diagnostic
events do not affect node depth. Full parses and fragment parses share this normalization.

Transparent category and Pratt rules are intentionally excluded. They emit a selected concrete
member or product instead of a node for the requested rule; defining a synthetic root for wholly
invalid transparent input needs a separate design.

This placement leaves recovery selection, event emission, replay, diagnostics, content encoding,
parse tables, and generated APIs unchanged. Well-formed streams already have the requested entry
boundaries at the outermost positions, so normalization returns their original event vector without
rebuilding it.

## Repro (language-agnostic)

Any grammar with a root rule that cannot start on some token exhibits it: parse a single such token
and observe the root is a synthetic `Error` node whose children end with the root-rule node, rather
than the root-rule node itself. The Excess grammar above is a ready fixture, but a minimal grammar
(`root = repeat(word)` parsed on a punctuation token) should reproduce it in `pulsars-syntax`'s own
tests.

## Acceptance tests

Add resilient-parser tests (in `pulsars-syntax`, using a minimal grammar or an existing fixture):

1. **Leading junk keeps the root** — parsing a leading unplaceable token yields a root whose kind is
   the entry rule, with the token recovered as an error child inside it; a diagnostic is emitted.
2. **Symmetry with trailing junk** — leading and trailing junk around the same valid body both keep
   the entry-rule root, differing only in where the `Error` child sits.
3. **Valid input unchanged** — a valid parse and an empty parse produce exactly the trees (and
   content identities) they do today.
4. **Deep leading junk** — several leading unplaceable tokens all land inside the entry-rule root.

## Constraints

- **No tree change for valid input.** Content identities of well-formed parses must not move — this
  must not ripple into downstream snapshots.
- **Lossless recovery preserved.** Every byte still appears in the tree; diagnostics unchanged in
  spirit (same errors reported).
- Trailing-junk recovery (already correct) stays as-is.

## How the consumer will use it (context, not requirement)

Excess's typed pipeline is `ast::parse(source) -> Program` (generated), which casts the root to the
`Program` typed node. Today that cast `.expect()`s and **panics** on leading-junk input, so the
generated lowering — which is otherwise total and recovers malformed input into diagnostics — is
unreachable for such input. With the root always being the `program` rule, the cast succeeds, the
recovered tree flows into lowering, and totality holds end-to-end. Excess will bump its pulsars pin
to the commit that lands this. (The old hand-written lowering walked the raw `Cursor` and never
cast, so it did not hit this; the migration to the typed pipeline is what surfaces it.)
