# Trivia stripping and content hashing

**Status: implemented.** Both features shipped, along with two steps the original doc did not
anticipate: retiring the `(u64, Node)` pairs (Feature 3), and making the kind-id maps `Option`
with a fallible `serialize_tree` (Feature 4 — closing a silent wrong-address bug the original
sketch would have shipped). The open questions at the end are resolved; the sections below record
what was built and why, including the places the implementation departed from this doc's
recommendation.

Two related additions that give consumers a **canonical, cosmetic-invariant form** of a
parsed tree: a `strip_trivia` transform (Feature 1) and a memoized structural hash on green
nodes (Feature 2).

The motivating consumer is a content-addressed compiler pipeline — one that addresses each
compilation artifact by a hash of its *meaning*, so that reformatting a file or editing a
comment does not re-address anything downstream. But neither feature is consumer-specific: a
trivia-free canonical tree and a structural node identity are generally useful (equality
checks, snapshot testing, incremental caching, tree diffing). Pulsars is the right home for
both because it already owns the green model, the trivia classification, and — in `cache.rs`
— a bottom-up structural hash it used to discard.

## Where things stand today

**Trivia is real green children.** The lexer classifies each terminal as trivia
(`ParseTable::terminal_trivia: Vec<bool>`, queried by `ParseTable::is_trivia(terminal)`).
The parser never sees trivia — both `driver.rs` (`Fork::lookahead`) and `builder.rs`
(`LexDriver::ensure_lexed`) skip it when producing lookahead — but the tree builder
re-attaches it losslessly: `LexDriver::place_pending` (`builder.rs`) pushes each buffered
leading-trivia token and then the significant token into the child buffer, so trivia lands
as ordinary `Node::Token` siblings, positioned **leading** to the following significant
token. It is not an attribute on a node and not a side channel — it is interspersed children,
which `Syntax::children()` and `Cursor::children()` surface directly.

**The typed AST already hides trivia, by kind.** Generated syntax-child accessors filter on
`syntax_kind()` (trivia are kind-less tokens, so excluded); the generated any-token accessor
filters on `is_trivia_kind` (`codegen.rs` `trivia_match`, built from the trivia terminal
names). So the AST view is *already* trivia-blind — but the underlying green tree is not, and
that green tree is what a content address would be computed over.

**Green nodes are position-free and interned.** `Syntax<L>` is an
`Arc<SliceWithHeader<SyntaxHeader{kind, width, hash}, [Node<L>]>>`; `Token<L>` is an
`Arc<SliceWithHeader<TokenHeader{kind, hash}, [u8]>>`. No offsets are stored — absolute spans are
computed lazily by the red layer (`Cursor`, accumulating `width`). Identity is `Arc::ptr_eq`
(`Node::ptr_eq`); `Cache` interns structurally identical subtrees to one `Arc`.

**The Merkle hash is now stored.** `cache.rs` computes a bottom-up structural hash — `kind`
folded with each child's `u64` for a node, `kind` folded with the text for a leaf. It used to be
threaded as `(u64, Node)` pairs purely as a dedup key and then dropped on the floor; it now lives
in the header (Feature 2), and the pairs are gone.

## Feature 1 — `strip_trivia` (canonical trivia-free tree)

**Goal.** Given a parsed green tree, produce a derived green tree with every trivia token
removed, otherwise structurally identical. Two trees that differ only in whitespace and
comments strip to the *same* canonical tree.

**Shape.** Free functions in `pulsars-syntax` (`src/strip.rs`), alongside `serialize_tree`:

```rust
pub fn strip_trivia<L: Language>(root: &Node<L>) -> Node<L>

pub fn strip_trivia_with<L: Language>(
    root: &Node<L>,
    cache: &mut Cache<L>,
    is_trivia: impl Fn(L::TokenKind) -> bool,
) -> Node<L>
```

> **Departure from the sketch.** This doc originally implied a one-argument call plus a separate
> cache-taking variant — three functions across two orthogonal knobs (predicate, cache). It
> collapsed to two: `strip_trivia_with` exposes both knobs and `strip_trivia` is a one-line
> wrapper over it. A third entry point taking only a cache would have been redundant.

Bottom-up rebuild, mirroring `cursor.rs::rebuild_root` / `serialize.rs::read_node`:

- `Node::Token(t)` — drop if its kind is trivia, else keep.
- `Node::Syntax(s)` — recurse into children, discard the trivia tokens, rebuild via
  `Cache::syntax` to intern and dedup the result.

The transform is **non-destructive**: it returns a new root and the original tree is
untouched. It shares no `Arc` identity with the original (widths and children change), but is
otherwise parallel.

**Edge case the sketch missed.** A root that is *itself* a trivia token — an all-trivia input,
which `builder.rs::finish` produces via its `trailing_trivia_only` branch — has nowhere to be
dropped to, since there is no empty `Node`. It survives unchanged. Only children are ever
filtered. Likewise, a syntax node whose children were *all* trivia becomes an empty node rather
than disappearing: stripping removes trivia, it does not reshape the tree.

**Classifying trivia at the tree level — resolved.** `ParseTable::is_trivia` is keyed by terminal
index, but a token carries `L::TokenKind`, so `strip_trivia` needed "is *this token kind* trivia"
without threading a `ParseTable`.

Resolved as **`TokenKind::is_trivia(&self) -> bool`**, defaulted to `false` — *not*
`Language::is_trivia` as this doc first recommended. The rationale still holds ("trivia is an
intrinsic property of a terminal in the grammar") but it argues for `TokenKind`, which is the
trait keyed on terminals: every other per-terminal predicate (`forbidden_following`,
`is_start_anchored`, `terminal_id`) already lives there with a default and a conditionally-emitted
override. `Language` has no methods at all, and `<L as Language>::is_trivia(k)` reads worse than
`kind.is_trivia()`. The default also means the hand-written test languages kept compiling.

Two generators emit the override, both mirroring the `is_start_anchored` template — emitted only
when the set is non-empty, otherwise the trait default stands:

- `codegen.rs::generate_with`, from the grammar's `trivia_regex` terminals. Note this generator
  did not previously consult `is_trivia()` at all — the trivia set only reached `generate_ast`.
- `#[derive(TokenKind)]`, via a new `#[trivia]` variant attribute. Not in the original plan, but
  the hand-written languages (tests, and anything not built through the grammar DSL) use the
  derive, so without it the trait method would have had no runtime coverage.

`generate_ast`'s `trivia_match`/`is_trivia_kind` were left alone — a different generated module,
keyed on name strings, already working.

**The dynamic-language escape hatch.** `TriviaPolicy` deliberately lives in the serialized
`ParseTable` rather than on a trait, because a trait method is fixed per language *type* and so
cannot vary for a language whose grammar is chosen or loaded at runtime. `TokenKind::is_trivia`
has exactly that limitation. Hence the explicit predicate parameter on `strip_trivia_with`: such
a language threads a closure over its own loaded table instead of relying on the generated
`is_trivia`.

**Interning the result.** The rebuild goes through `Cache::syntax`/`Cache::token`, not the raw
`Syntax::new`/`Token::new`, so canonical subtrees dedup — leaves included. A shared `Cache` across
strips makes identical stripped subtrees `ptr_eq`, which is exactly the property a caller wants
when comparing or memoizing, and is why the cache is a parameter rather than an internal detail.

**Non-goals — what the stripped tree must *not* be used for.** Offsets over the stripped tree
no longer map to source positions, so it is an **identity/comparison artifact only**.
Diagnostics, editing, and span reporting stay on the original lossless CST. This is a
projection *for hashing and equality*, never a replacement for the parsed tree. The rustdoc on
`strip_trivia` says so, in those words.

## Feature 2 — memoized structural hash on green nodes

**Goal.** Give every green node a stable structural hash, computed once, so structural
identity is a `u64` compare rather than a deep walk — and so a caller can detect "this subtree
changed" cheaply. `cache.rs` already computed exactly this value during interning; it is no
longer discarded.

**Shape.** The hash lives in the header — `SyntaxHeader { kind, width, hash }`,
`TokenHeader { kind, hash }` — and is read back via `structural_hash()` on `Syntax`, `Token` and
`Node`. Named in full rather than `hash()` so it does not read as `std::hash::Hash`, which these
types do not implement.

**One hash function, two callers.** `Cache::syntax_hash`/`token_hash` were extracted to
`pub(crate)` free functions in `cache.rs`. `Cache` calls them to probe *before* constructing;
`Syntax::new`/`Token::new` call them to populate the header. Sharing one definition across both
paths is what makes it impossible for the stored hash and the interning key to disagree — the
invariant the whole feature rests on, pinned by
`a_cache_free_rebuild_hashes_the_same_as_a_cached_build`.

**Decisions — resolved:**

- **Construction paths without a `Cache`.** Option (a): `Syntax::new` recomputes the fold from its
  children's *stored* hashes. O(children), not O(subtree), and the header stays immutable — no
  `OnceCell`. `Syntax::new` already collects its children into a `Vec` to sum the width, so this
  is one extra pass over a slice already in hand. This is what keeps `cursor.rs`'s cache-free
  rebuilds correct without threading a hash through them.
- **Trivia and the hash.** Unchanged from the sketch: the memoized node hash is the honest
  *full-tree* hash, trivia included, because trivia are real children. The canonical hash is
  "strip, then read the stripped root's hash" — Feature 2 composes with Feature 1 rather than
  trying to be canonical on its own. `Syntax::structural_hash`'s rustdoc points at `strip_trivia`
  for the cosmetic-invariant number.
- **Collision discipline.** Unchanged: `Cache` still narrows by hash and then confirms with a
  per-child `Arc::ptr_eq`. The rustdoc on `structural_hash` states that a `u64` match is a
  fingerprint, not proof of equality, and that any identity decision must confirm structurally.
- **Width.** `u64` FxHash, parity with `cache.rs`. Not widened.

**Not serialized.** The wire format is unchanged (tag + id + len + bytes); `deserialize_tree`
repopulates hashes through `Cache`/`new` on the way in. So the format stays stable and
deterministic, and the hash never becomes part of the durable artifact.

**Boundary — pulsars stays crypto-agnostic.** The memoized hash is `FxHash` (`u64`), a fast
*in-process* structural fingerprint — for interning, equality, and change detection. It is
**not** a durable, cross-process content address, and pulsars does not pretend it is. A
consumer that wants a persistent address (e.g. a SHA-256 key into a content-addressed store)
computes it itself over pulsars' **deterministic serialization** of the canonical tree —
`serialize_tree(strip_trivia(root))`. Pulsars' job is to make that input canonical and its
serialization deterministic; the choice of cryptographic hash and the store are the consumer's.
This keeps pulsars free of a crypto dependency and lets each consumer pick its own address
scheme.

## Feature 3 — retiring the `(u64, Node)` pairs

Not in the original plan, but the direct consequence of Feature 2: once every node carries its own
hash, the `(u64, Node<L>)` pairs threaded through `builder.rs`, `serialize.rs` and
`token_reader.rs` are a *second source of truth for the same number*. Two values that must agree
and nothing enforcing it.

They are gone. `Cache::token` returns `Token<L>`, `Cache::syntax` takes `&mut Vec<Node<L>>` and
returns `Syntax<L>`, `LexDriver`'s `children`/`leading`/`lookahead` hold bare nodes and tokens, and
`read_node` returns a bare `Node<L>`. The flat-buffer + `Range` protocol `Cache::syntax` requires
is otherwise unchanged.

This touches the parser hot path, so it landed after Features 1 and 2 and is separable from them.

## Serialization as the hashing substrate

Durable content addressing is defined as: strip to canonical form, serialize deterministically,
hash the bytes. So `serialize_tree` must be **deterministic** over a given tree (same tree →
same bytes, independent of build history or `Arc` layout) and must round-trip through
`deserialize_tree`.

Confirmed on inspection: the output is a pure structural function of the tree — tag,
`terminal_id()`/`rule_id()`, lengths and UTF-8 bytes, in preorder, with fixed-width LE integers.
No pointers, no hashes, no `HashMap` iteration, no allocation-dependent state. Two structurally
identical trees serialize identically regardless of interning history.

The contract test is `tests/strip_trivia.rs::trees_differing_only_in_trivia_strip_to_identical_bytes`
— `serialize_tree(strip_trivia(a)) == serialize_tree(strip_trivia(b))` over `"1+2"`, `"1 + 2"`,
`"1  +\t2"`, `"1\n+\n2"`, `" 1 + 2 "`, `"1 /*note*/ + 2"`.

## Feature 4 — ids are `Option`, and serialization is fallible

The first draft of this work left a trap: `TokenKind::terminal_id` and `SyntaxKind::rule_id`
defaulted to the sentinel `usize::MAX`, which serialized as `0xFFFF...` and decoded back to
`error()`. A language that did not override them collapsed *every* kind to the same id — so two
structurally unrelated trees serialized to identical bytes, and a content-addressed consumer
would file them under one address. Silently. No test language in the crate overrode them.

Both directions are now `Option`:

```rust
fn terminal_id(&self) -> Option<usize>;          fn from_terminal_id(id: usize) -> Option<Self>;
fn rule_id(&self)     -> Option<usize>;          fn from_rule_id(id: usize)     -> Option<Self>;
```

**Why `Option` and not a required method.** A required method would move the failure to compile
time, which is strictly better — but it is unimplementable. `from_terminal_id` is called from
`builder.rs::advance_as` with a **parse-table terminal id**, so the forward and inverse maps must
agree with the table's numbering, which is assigned when the *grammar* is compiled (exact literals
sorted before regexes). `#[derive(TokenKind)]` cannot know those ids. For a hand-written language,
"this kind has no table id" is a real and permanent state, and `Option` is the honest way to say
it. Only `Language::generate` can produce the override — or, now, a hand-written language that
declares its ids explicitly via the new `#[terminal_id(N)]` variant attribute on the derive.

**`serialize_tree` is fallible**, returning `Result<Vec<u8>, SerializeError>` whose two variants
name the offending kind. This is deliberately not placeholder-and-continue, for the reason above:
a placeholder is precisely what makes two unrelated artifacts share an address.

**`deserialize_tree` rejects unknown ids** with `DeserializeError::UnknownId` instead of mapping
them to `error()`. That fixes a second, quieter bug in the same stroke — a blob written for a
*different* language previously deserialized "successfully" into a plausible-looking tree of error
nodes rather than failing.

**Error kinds keep real ids.** Worth flagging because it is easy to get wrong: error-recovery
nodes and error tokens are ordinary members of a malformed parse's tree, so `Error` cannot be an
unmapped kind or no recovered parse would serialize. Tokens already gave `Error` an id just past
the real terminals; rules now do the same (`error_rule_id = rules().len()`), and both directions
have explicit arms. `Eof` is the one kind that maps to `None` — it is synthetic and never appears
in a tree. Pinned by `error_kinds_get_real_ids_so_a_recovered_parse_still_serializes`.

`different_tokens_serialize_differently` remains the negative control that the ids actually
discriminate, rather than merely existing.

## Testing notes

- `crates/pulsars-syntax/tests/strip_trivia.rs` — the Feature 1 contract (above), plus
  idempotence, non-destructiveness, `ptr_eq` under a shared cache, the explicit-predicate escape
  hatch, the Feature 2 hash invariants, and both Feature 4 failure paths (an unmapped kind refuses
  to serialize; an unknown id refuses to deserialize).
- `crates/pulsars-syntax-builder/tests/token_kind_codegen.rs` — that `is_trivia` is emitted for a
  grammar with trivia terminals and absent for one without, and that `Error` kinds get real ids in
  both directions. This is also the *only* coverage of
  `generate()` at all: `format_source` silently falls back to the raw token string when generated
  code fails to re-parse, so a malformed `quote!` in the `impl TokenKind` block would otherwise go
  unnoticed. Every test there parses the output with `syn`.

**Not verifiable in this workspace.** There is no language crate and no `build.rs` here — the JS
language crate is a downstream consumer. So the `generate_with` change is only checked by
string-plus-`syn` assertions; confirming it end-to-end needs a rebuild of the downstream crate
against this.
