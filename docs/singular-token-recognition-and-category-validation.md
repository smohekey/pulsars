# Singular-token recognition and category validation

## Design and implementation plan

**Status:** both prerequisites are implemented and workspace-verified. The generated modules
lowerer exercises the agreed singular-token builder spelling end to end.

**Scope:** two language-agnostic prerequisites exposed by a real downstream consumer:

1. exact structural recognition over a singular generated token role; and
2. build-time rejection of syntax-category members that cannot appear in the generated typed
   category.

The changes stay within `pulsars-hir-builder` and `pulsars-syntax-builder`. They add no
Excess-specific names or semantics.

## Motivation

A Pratt product such as a binary expression exposes its operator as an `AnyToken` role with
cardinality `One`. On a symbolic lowering input that role becomes `Tokens<One>`. Existing
structural recognition is implemented only for `Tokens<Many>` and `Nodes<_, Many>`, so a language
cannot select independently named HIR targets for `+`, `-`, and the other spellings while retaining
one syntax-node kind.

Separately, `category(...)` documents that every member must be a nonterminal rule. The parser
builder currently accepts other expressions, while category discovery silently ignores them.
Parsing can therefore succeed even though the generated typed category cannot represent every arm.
That must fail during `Grammar::build` instead.

## Fixed constraints

- Lowering remains direct generated Rust. No runtime pattern interpreter or dynamic registry is
  introduced.
- Exact matching remains trivia-insensitive and uses the existing `exact(...)` structural value.
- An exact mismatch is `NoMatch`; after the exact match selects the target, construction failure is
  `Failed`.
- Singular recognition does not capture or construct scalar token text. It only selects a target;
  source-backed syntax remains the value mechanism.
- Existing repeated-role recognition and its complete-sequence semantics remain unchanged.
- Syntax categories remain sums of generated AST node/category types. Token variants are not added.
- `category(...)` remains a complete rule body, not a combinator nested inside another expression.
- Valid guarded nonterminal members and nested categories remain supported.

## Agreed singular-token authoring shape

The agreed shape is:

```rust
fn addition() -> Lowering {
    lowering("addition", |binary: Input<ast::Binary>| {
        binary.operator().recognize(exact("+"), || {
            named("lhs", binary.lhs().lower_with(expression()))
                .named("rhs", binary.rhs().lower_with(expression()))
                .propagate_failure()
        })
    })
}
```

`recognize` is preferred over extending `match_sequence` because the selected role is singular, not
a one-element collection. Reusing `exact(...)` preserves the established exact-spelling
vocabulary. The callback has no arguments because singular token recognition exposes no captured
value.

The example deliberately does not call `.commit()`. Commitment affects mismatches after a matched
sequence element; a singular exact predicate has no later element or trailing input to reject.
Once it matches, the target has already been selected and an ordinary construction failure is
`Failed`. Accepting a meaningless committed wrapper would suggest a semantic distinction that does
not exist.

The alternatives considered were:

- `match_one(exact("+"), || ...)`, which is more specific but introduces another matching
  verb; and
- allowing `match_sequence((exact("+"),), |()| ...)` on `Tokens<One>`, which minimizes
  vocabulary but misrepresents the role's cardinality.

The agreed spelling remains available only where the generated role cardinality makes sense;
the first slice targets `Tokens<One>`, not an unconstrained `Tokens<C>` implementation.

## Slice 1 — reject incomplete syntax categories

**Status: implemented.** `Grammar::build` now rejects nested category expressions and reports every
unsupported member through structured `CategoryMemberError` values. Validation and category
metadata use one shared classifier; guarded nonterminals and nested category rules remain valid.

Validate every reachable `Expression::Category` while constructing `Language`, before roles and
category metadata are cached. Reject a category expression nested anywhere other than the complete
body of its rule, matching the existing treatment of nested `pratt(...)`.

One shared member classifier must drive both validation and category discovery so the accepted
grammar shape cannot diverge from generated metadata. It accepts:

- a direct nonterminal rule; or
- a sequence of zero-width assertion terminals followed by exactly one nonterminal rule.

It rejects direct terminals, named expressions, ordinary multi-value sequences, repetition,
optional expressions, alternatives, and nested combinators. A category that contains another
category does so through its nonterminal rule and remains valid.

Add a structured `LanguageError` that identifies at least the category rule, zero-based member
index, and unsupported shape. The exact public representation of the shape description is an
implementation detail; tests should assert the structured fields rather than only rendered text.

Tests:

- direct terminal member is rejected;
- an ordinary sequence is rejected;
- a category nested inside another expression is rejected;
- a guarded nonterminal member remains accepted;
- a nested category remains accepted and flattened;
- existing generated category snapshots are unchanged; and
- `cargo test -p pulsars-syntax-builder` passes before proceeding.

Evidence:

- focused syntax-builder tests pass, including the new failure and preservation cases;
- all previously generated language and AST snapshots remain unchanged;
- `cargo clippy -p pulsars-syntax-builder --all-targets -- -D warnings` passes; and
- `cargo test --workspace` passes.

Likely implementation files:

- `crates/pulsars-syntax-builder/src/language.rs`;
- `crates/pulsars-syntax-builder/src/language_error.rs`;
- `crates/pulsars-syntax-builder/src/roles.rs`; and
- `crates/pulsars-syntax-builder/tests/ll1.rs`.

## Slice 2 — recognize a singular token role

**Status: implemented.** `Tokens<One>::recognize` accepts the sealed exact-token predicate,
records source cardinality in the resolved plan and schema identity, and generates a direct match
against the role's `Option<String>` projection without constructing a sequence.

Add a sealed singular-token pattern bound implemented only for the existing exact pattern. The
authoring method returns the same `Recognized<Body>` boundary as repeated recognition.

Retain the source role's cardinality in the unresolved and resolved recognition models. Include it
in deterministic plan inspection and the HIR schema fingerprint so singular and repeated
recognition cannot share an identity accidentally.

Generated code projects `Tokens<One>` through its runtime `Option<String>` role result, treats the
present token as source index zero, and directly compares its spelling. It may reuse the existing
ordered-recognition machinery internally, but generated source must not allocate a collection just
to inspect one token. A missing required token and an exact mismatch both produce `NoMatch`; after
the exact match selects the target, dependent lowering failure is `Failed` and follows the target's
existing recovery policy.

Tests:

- plan inspection records a singular token source and one exact element;
- plan identity differs between singular and repeated recognition;
- a spelling mismatch falls through to the next category member;
- a successful exact match followed by dependent failure does not fall through;
- missing malformed input follows the declared fallback/recovery path without panicking;
- generated Rust uses the generated singular role directly and contains no interpreter or dynamic
  target lookup;
- compile-pass coverage proves the method exists on `Tokens<One>`;
- compile-fail coverage proves it is unavailable on unrelated role shapes; and
- the modules Pratt fixture exercises the generated runtime path through its singular operator
  role.

Evidence:

- resolved-plan tests cover singular metadata and a cardinality-only schema-fingerprint change;
- generated-source inspection confirms direct singular role projection with no temporary
  collection;
- trybuild coverage accepts `recognize` on `Tokens<One>`, rejects it on an unrelated repeated role
  shape, and rejects the deliberately meaningless committed wrapper;
- the modules fixture covers exact success, spelling fallthrough, a missing malformed operator,
  and recovery from dependent failure after a successful match;
- focused Clippy passes with warnings denied; and
- `cargo test --workspace` passes.

Likely implementation files:

- `crates/pulsars-hir-builder/src/lib.rs`;
- `crates/pulsars-hir-builder/src/codegen.rs`;
- `crates/pulsars-hir-builder/tests/plan.rs`;
- generated-lowering compile fixtures; and
- `examples/pulsars-modules/build.rs` plus its lowering tests.

Review gate:

- preserve the agreed public Rust call site exactly;
- review Slice 1 independently before beginning Slice 2;
- inspect generated Rust and resolved plan metadata, not only snapshots;
- run focused tests, both generated compile suites, `cargo test --workspace`, formatting, and
  Clippy with warnings denied; and
- confirm the implementation contains no language-specific operators beyond fixture data.

## Explicitly deferred

- singular node-role predicates or captures;
- optional-token recognition;
- token-to-scalar HIR fields;
- arbitrary token predicates beyond exact spelling;
- named lowering actions; and
- changes to Excess's grammar, HIR schema, semantic occurrence identities, or compiler queries.
