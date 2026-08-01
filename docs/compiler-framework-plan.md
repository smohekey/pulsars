# Language-agnostic compiler framework

## Design and implementation plan

**Status:** implemented through the language-agnostic Stage 8 integration slice and the optional
Gitana storage adapter. The current branch contains generated HIR data and direct lowerers, typed
structural role-sequence matching, source-backed HIR leaves, the incremental resolver and
persistence layers, and an end-to-end generated modules example with measured edit and restart
workloads. The allocation-free `Syntax::non_trivial()` projection provides the agreed
trivia-skipping view for semantic query equivalence. Named lowering actions remain deferred until a
concrete structural transformation requires them. Excess adoption has begun at the design-review
boundary and identified two language-agnostic prerequisites — singular-token lowering recognition
and strict syntax-category member validation. Both are now implemented and workspace-verified as
described in
[`singular-token-recognition-and-category-validation.md`](singular-token-recognition-and-category-validation.md).

**Scope:** reusable lowering, generated HIR, and incremental compiler infrastructure for
Pulsars-generated languages.

**Stability boundary:** the implemented API spellings, crate boundaries, and HIR representation are
the current framework surface. Items retained under "Explicitly open decisions" below remain
unsettled and must not be inferred from earlier prototypes.

This document is the normative planning artifact for the compiler-framework work. The existing
`docs/compiler-framework.md` and the uncommitted compiler crates describe an earlier research
prototype. They are evidence and possible implementation material, not accepted architecture.
Passing prototype tests does not imply that its APIs, generic IR, lowering interpreter, action
registry, persistence model, or crate boundaries should be retained.

## Intended outcome

Pulsars should grow from a parser generator into a language-agnostic compiler framework without
absorbing the semantics of any particular language.

A language author should be able to:

1. describe a grammar with the existing grammar builder;
2. describe generated HIR targets and their lowering from the generated syntax API with a
   similarly shaped builder;
3. inspect and validate the resulting lowering plan at build time;
4. generate typed HIR types and specialized Rust lowering functions;
5. run those functions over parsed syntax to obtain a recovered HIR root, provenance, and
   diagnostics; and
6. optionally evaluate later compiler work through an incremental query engine with pluggable
   persistence.

Excess is a future consumer and integration test. It is not the source of the framework's type
model, naming, recovery policy, or semantic concepts.

The intended flow is:

```text
grammar builder
      |
      v
generated syntax types and typed role API
      |
      | used by
      v
LoweringPlan::build -----> first-class Hir
                                 |
                                 +---- resolved lowering plan:
                                 |     validation and inspection
                                 |
                                 v
                    generated HIR types and lowerers
                                 |
source -> parser -> CST --------+----> recovered HIR value + origins + diagnostics
                                              |
                                              v
                                   optional incremental queries
```

`Hir` is a build-time model containing the resolved lowering plan. It generates the HIR types and
runtime lowering functions; it is not one runtime HIR tree. Runtime lowering executes generated
Rust directly and does not interpret the plan.

## Agreed design

### Language independence

The reusable crates must contain no Excess-specific concepts. Core tests should use at least two
small generated languages with materially different grammar shapes. An Excess integration comes
only after the generic contracts work independently.

Language-owned concerns include:

- the meanings of HIR targets and fields;
- name resolution, typing, visibility, and nominal identity;
- language-specific diagnostics and recovery targets;
- normalization and later IR choices;
- module systems, WIT, and runtime mounting; and
- any language-specific cycle policy.

The framework owns construction mechanics, generated types, dependency recording, validation,
recovery plumbing, and incremental execution.

### Symmetry with the grammar builder

The lowering API should follow the grammar builder's functional, one-definition-per-name style.
A Rust function returns a non-generic `Lowering` handle, and a string passed to `lowering` is the
stable target identity:

```rust
fn program() -> Lowering {
    lowering("program", |program: Input<ast::Program>| {
        named("commands", program.commands().lower_with(command()))
    })
}
```

The example shows the intended shape, not final method signatures.

The top-level build follows the grammar builder directly:

```rust
fn hir() -> Result<Hir, HirError> {
    LoweringPlan::build((), |hir| {
        hir.name("example").root(program())
    })
}
```

The correspondence is:

```text
Grammar::build      -> Language
LoweringPlan::build -> Hir

rule(...)           -> Rule
lowering(...)       -> Lowering

Language::generate  -> parser and AST source
Hir::generate       -> HIR types and specialized lowering source
```

`LoweringPlan` owns the ambient, memoizing build context, corresponding to `Grammar`. The returned
`Hir` owns and exposes the resolved lowering graph, corresponding to `Language`.

As with grammar rules:

- the helper function is organization, not target identity;
- the target is named by a string;
- calling a helper repeatedly returns the same memoized target handle;
- the handle is installed before its body is built, allowing direct and mutual recursion;
- each target has one body;
- references are collected transitively from a chosen root; and
- registration order is not semantically significant.

A second attempt to bind a body for the same target is an error. Repeated references to the
already-bound target are not.

### Combined HIR schema and lowering

There is no separately authored HIR schema and no requirement that target Rust types exist before
the builder runs. Each lowering definition simultaneously declares:

- a named HIR target;
- its product fields or category members; and
- how generated syntax constructs it.

`lowering(name, ...)` and `named(name, ...)` are contextual constructors. The outer
`lowering("program", ...)` establishes that enclosed construction belongs to the generated
`program` target. An inner `named("commands", ...)` establishes that its enclosed construction
belongs to the `program.commands` field. The names determine the construction context rather than
being labels attached after construction.

Consequently, a concrete lowering body containing `named(...)` fields is already a product
construction. It does not require a separate `construct(...)` wrapper.

The free `named(...)` constructor starts the product's field list. Its `.named(...)` method
appends another sibling field within the same target context:

```rust
named("name", command.name().lower_with(name()))
    .named("values", command.values().lower_with(expression()))
```

The chain does not nest `values` inside `name`. Each call establishes an adjacent field context;
the returned value is the accumulated product construction. Call order defines generated field
order, and duplicate field names are a plan-build error.

For a product target, `named(...)` construction expressions define the generated fields. The
builder infers each field's cardinality and target from its expression:

```rust
named("commands", program.commands().lower_with(command()))
```

Conceptually declares a `commands` field containing many `command` targets. The generated Rust
type, enum variants, field identifiers, accessors, and lowering code all derive from that same
plan entry.

This avoids two declarations drifting apart while keeping the output vocabulary language-defined
through string names.

Source-backed leaves retain a generated AST node without assigning language semantics to its
tokens:

```rust
fn name() -> Lowering {
    lowering("name", |name: Input<ast::WordMember>| syntax(name))
}
```

`syntax(input)` returns a generic `Syntax<T>` builder body. The lowering-body protocol retains the
same `T`, so attempting to construct a target from a different symbolic input fails at Rust compile
time. The generated nominal HIR target stores the existing immutable green allocation directly:

```rust
pub struct Name {
    syntax: pulsars_syntax::Syntax<<ast::WordMember as AstNode>::Language>,
}
```

`Syntax<L>` is already `Arc`-backed, so the HIR leaf adds neither another sharing layer nor a deep
copy. Its inherent `syntax()` accessor exposes the complete lossless subtree, including trivia.
`Syntax::non_trivial()` returns an allocation-free `NonTrivial<L>` projection over that same green
allocation. HIR equality and content encoding traverse this projection, which retains syntax
structure and significant token text while skipping trivia; they do not materialize a stripped
copy. Exact lossless inspection remains available through the retained green subtree.

There is no framework-owned scalar registry and no built-in HIR `Text`. A language that needs to
retain a lexical construct defines a grammar node for it and lowers that generated AST type as a
syntax-backed target. Raw token roles and token pattern elements may participate in recognition,
but they do not construct HIR fields. Token captures were removed rather than retained as an
unusable or speculative action API.

Generated `AstNode` implementations expose `syntax() -> Option<Syntax<Language>>`. It clones the
current green subtree's existing `Arc`; `None` means the editor handle became stale. A generated
syntax target treats that as committed `Failed` with a structured `StaleSyntax` diagnostic.

### Pull-oriented construction

Lowering is target-centric. Requesting a target pulls the source roles and dependent target
lowerings required to construct it:

```text
program
  pulls program.commands
    lowers each with command
      selects a concrete command target
        pulls that target's required members
```

This applies both while building the plan and in generated execution:

- plan construction starts at a root and discovers referenced definitions;
- generated lowering starts with the requested target and recursively constructs its
  dependencies.

There is no global push pass that visits syntax nodes and asks what outputs they might emit.

### Categories

Sum types use the same category model as generated grammar categories:

```rust
fn command() -> Lowering {
    lowering("command", |_command: Input<ast::Command>| {
        category((let_command(), application()))
    })
}
```

Each concrete target remains independently defined and named. The category definition owns an
ordered list of member targets, and code generation emits a typed sum over their generated types.

Member order is significant for matching. A category can try a member and receive one of three
conceptual results:

- `NoMatch`: this member did not recognize the source, so try the next member;
- `Matched`: construction succeeded; or
- `Failed`: the member committed to the source but construction failed, so diagnose and recover
  rather than reinterpret the input as another member.

This distinction is necessary for reserved forms. Once a source is recognized as a `let` form,
malformed operands must not cause it to fall through and become a general application.

### Typed syntax-side authoring

The source side of the builder is type-driven by the generated grammar/AST API. The output side
continues to use language-defined string names.

The closure passed to `lowering` receives a symbolic `Input<ast::Program>`, not a runtime
`ast::Program`. Generated extension traits expose the same fluent role names as the runtime AST:

```rust
use language_syntax::ast::{CommandRoles, MemberRoles, ProgramRoles};

program.commands()
command.members()
member.value()
```

Role traits are ordinary exports of the generated `ast` module and are imported explicitly.
Generation does not add an `ast::prelude` module.

`Input<T>` is deliberately distinct from `pulsars_syntax::Source<'_>`, which is the parser's
borrowed source-text wrapper.

Those calls record typed source selections into the plan. Their Rust types preserve:

- the source AST node or category type;
- whether the role contains syntax, a token, or a category;
- cardinality (`One`, `Optional`, or `Many`); and
- the operations permitted on that selection.

Using a role that does not exist on the source type should fail to compile. Applying a collection
operation to a singular role should also fail to compile.

To avoid coupling generated syntax to a lowering crate, `pulsars-syntax` should own a small,
neutral symbolic-role protocol. Syntax generation can then emit blanket extension traits over
that protocol. Runtime AST accessors and symbolic builder accessors share names because their
receiver types are different.

Generated AST node and category types implement the existing `AstNode` concept. That concept
should be shared through `pulsars-syntax`, rather than introducing a parallel marker solely for
lowering. The shared trait also supplies a stable generated language-and-node identity; lowering
plans persist that identity rather than a host-build `TypeId`.

`RoleSource<Role>` is the companion projection protocol, not another kind of node. Syntax
generation emits one role identity type per grammar role; that type records its `Owner: AstNode`,
node-or-token target, declared cardinality, and stable role name. The runtime owner and
`Input<Owner>` both implement projection for that role: the runtime implementation resolves it
through the node's editor and handle, while the symbolic implementation records the same typed
selection in the lowering plan. Distinct roles remain distinct types even when they share a target
and cardinality.

Generated per-node role extension traits are the canonical read-side declaration. Existing
inherent runtime accessors remain thin forwarding conveniences, while runtime-only mutators remain
inherent. A `Many` node projection uses a generated lazy `AstChildren<T>` iterator so the role
trait has a named associated output without changing the existing public iterator accessor.

Static trait methods directly on the AST type are not the chosen design: existing inherent
instance accessors win ordinary method resolution and make the static form require awkward UFCS.

### Compilation boundary

Typed lowering generation uses two language crates:

```text
language-syntax
  build.rs -> generated parser, AST types, and symbolic role traits
  lib.rs   -> exports those generated types

language-hir
  build.rs -> depends on language-syntax and uses its AST types in the lowering builder
  lib.rs   -> includes generated HIR types and specialized lowerers
```

The syntax crate is both:

- a build dependency of the HIR crate, so the HIR build script can type-check
  `Input<syntax::ast::Program>` and its generated role methods; and
- a normal dependency of the HIR crate, so the generated runtime lowerers can consume the target
  build's syntax values.

This boundary is required by Rust's build ordering. In the current Pulsars flow, AST types are
written to `OUT_DIR` by a build script and compiled only after that script completes. The same
build script therefore cannot use those generated types to build a typed lowering plan.

The builder uses the compiled syntax types for Rust type checking, but records stable generated
syntax kind and role identities in the plan. It must not persist host-build `TypeId` values or
otherwise assume that the build-dependency and target-dependency instances share runtime type
identity.

Keeping syntax and HIR generation in separate crates also preserves the intended ownership
boundary: syntax generation does not depend on a particular HIR, while a language may define more
than one downstream lowering over the same generated syntax API.

### Structural source matching

Common source recognition should use grammar-style structural combinators rather than raw child
indices:

```rust
fn let_command() -> Lowering {
    lowering("let-command", |command: Input<ast::NonEmptyCommand>| {
        command.members().match_sequence(
            (
                exact("let").commit(),
                capture::<ast::WordMember>(),
                capture_many::<ast::Member>(),
            ),
            |(name, values)| {
                named("name", name.lower_with(name_value()))
                    .named("values", values.lower_with(expression()))
            },
        )
    })
}
```

This is illustrative API. The important semantics are:

- patterns operate over complete typed repeated roles;
- exact elements recognize one significant spelling, ignore trivia, and do not become callback
  arguments;
- only explicit captures become callback arguments, with typed `One` or `Many` cardinality;
- generated category-to-member `AstCastFrom` evidence rejects impossible node captures during
  Rust compilation, while generated runtime code performs the corresponding direct `AstNode`
  cast;
- the callback runs while constructing the plan over symbolic captures;
- no opaque runtime closure is stored;
- `.commit()` takes effect after its element matches: an earlier mismatch is `NoMatch`, while a
  later mismatch is committed `Failed`;
- the complete role must be consumed, and a `Many` capture is terminal;
- a final total fallback can be required where a category is intended to be total; and
- positional navigation, if provided, is an exceptional escape hatch rather than the primary
  model.

Recognition is optional metadata on a named target, orthogonal to that target's unit, product, or
category definition. Generated lowering projects and matches it directly; there is no pattern
interpreter. Captured source indices remain attached to the generated locals so dependent
lowering and field provenance use the original role occurrence. The initial committed mismatch
diagnostic is intentionally structural:

```rust
DiagnosticKind::PatternMismatch {
    role,
    pattern_index,
    source_index,
}
```

A present mismatch anchors the offending role occurrence, a missing item anchors the role owner,
and trailing input anchors the first extra occurrence.

### Future named actions

Most lowering consists of selection, matching, collection mapping, target construction, and
recovery. If a concrete language later demonstrates a structural transformation that cannot be
expressed with that vocabulary, it may motivate a named, typed action. No action API is part of
the accepted builder surface yet.

An action reference in the builder contributes a typed action signature to the plan. Code
generation emits a language-specific action trait, and generated lowerers call that trait
directly. The language implements the trait in ordinary Rust.

There is no runtime action registry, string lookup, or interpreter dispatch. The action's stable
name is plan metadata and a code-generation input; a missing implementation is an ordinary Rust
compile error.

If the same action name is referenced with incompatible signatures, plan validation fails.

### Diagnostics and recovery

Potentially failing construction must declare its behavior:

- recover with an ordinary named target; or
- deliberately propagate failure to an enclosing recovery point.

Recovery targets are part of the same target graph and generated HIR. They are not side-channel
placeholder values hidden from the language.

Products declare propagation once at the target level rather than on every field:

```rust
named("key", member.key().lower_with(key()))
    .named("value", member.value().lower_with(value()))
    .propagate_failure()
```

Categories own recovery because a product cannot return an unrelated generated type:

```rust
category((call(), reference()))
    .otherwise(unknown_expression())
    .recover_with(error_expression())
```

`otherwise` runs only when every ordinary member returns `NoMatch`. `recover_with` runs only after
a member commits and returns `Failed`; a committed failure never falls through to `otherwise`.
Either outcome can instead be explicitly propagated with `propagate_no_match()` or
`propagate_failure()`. Policy targets accept the category's original syntax input, are explicit
generated HIR variants, and are not inserted into normal matching order. The same named target may
serve both policies.

After a category member commits:

- a missing required role, failed action, or failed dependent lowering emits a diagnostic;
- the declared recovery path constructs a value; and
- later category members are not tried.

Generated functions use a private control-flow result:

```rust
enum LoweringAttempt<T> {
    NoMatch,
    Matched(Lowered<T>),
    Failed(LoweringFailure),
}
```

Once a product has committed, a dependent `NoMatch` is promoted to `Failed`; it cannot make the
product eligible for reinterpretation by a later category member. An absent required role fails,
an absent optional role becomes `None`, and an empty repeated role succeeds. Repeated lowering
stops at the first failure that escapes the element target.

`LoweringFailure` is structural data containing the target, prospective root-relative HIR path,
source anchor, and a kind such as missing required role or dependent no-match. Parents prefix the
HIR field and collection index while propagating it. Failures use an ordinary vector because they
are exceptional; successful provenance uses the shared representation below.

Recovery moves the structural failure into an immutable diagnostics artifact before constructing
the recovery target. `otherwise` does not diagnose automatically. Initial diagnostics carry
schema identities, target, HIR path, syntax anchor, and structured kind, but no rendered message,
language-specific wording, or eagerly resolved byte range.

The generator computes `may_no_match` and `may_fail` summaries to a fixed point across the
recursive target graph. Fallback and recovery remove an escaping outcome only when their own
target is total. Cyclic recovery that never reaches a constructible value is rejected. The public
root is generated only when neither outcome can escape; it has no panic or hidden fallback:

```rust
pub fn lower(source: &syntax::Root) -> (Lowered<HirRoot>, Diagnostics);
```

Diagnostics remain a distinct artifact from the lowered semantic value and provenance.

### Provenance and span reconstruction

Semantic HIR is position-free. Source provenance is a required parallel occurrence layer and is
never part of an interned semantic allocation's structural identity.

The reconstruction chain is:

```text
HIR occurrence
      |
      v
syntax anchor
      |
      v
current source-location map
      |
      v
SourceId + byte range
```

A syntax anchor identifies an occurrence in the trivia-free syntax structure. It must not be a
green pointer, a host-build `TypeId`, or a trivia-sensitive raw child index. Parsing separately
provides the current mapping from those anchors to source locations. The source identifier is
supplied by the language or workspace; Pulsars must not assume filesystem paths are the only
source identity.

Anchors are root-relative paths of typed syntax roles:

```rust
SyntaxStep {
    role: SyntaxRoleId,
    index: u32,
}
```

The root input has an empty anchor. Singular and present optional roles append index zero;
repeated roles append their semantic element index; absent optional roles have no occurrence; and
categories are transparent. Token roles use the same path model. The existing editor `Handle` is
not an anchor: it is local to an editor's handle table and resolves through green-child paths that
include trivia.

Syntax generation emits a canonical `#[repr(u32)]` role enum ordered by owning syntax type plus
role name, a compact common `SyntaxRoleId`, and a whole syntax-schema fingerprint. `AstRole`
exposes the generated identity. `AstNode` and `AstRole` also expose their exact generated Rust
identifiers as code-generation metadata, separate from semantic identities and fingerprints, so
the HIR generator does not duplicate syntax naming rules.

The syntax layer generates an immutable location snapshot on demand:

```rust
let locations = syntax::source_locations(&root, source_id);
```

It walks generated roles, records the current range for every logical anchor, and carries the
syntax-schema fingerprint. Rebuilding this snapshot after an edit updates spans without requiring
semantic lowering to rerun. It does not retain a live `SharedEditor`; older maps remain honest
snapshots. Resolution rejects a mismatched schema.

Contextual construction supplies default origins:

- a target constructed by `lowering(name, |input| ...)` originates from that input occurrence;
- a field constructed by `named(name, selection)` originates from the selected role or typed node
  capture;
- a recursively lowered target inherits the selected child occurrence;
- a source-backed syntax leaf inherits its selected AST-node occurrence;
- an action result inherits its arguments unless the lowering explicitly selects another origin;
  and
- a recovery value retains the failed input as its anchor and is marked synthetic/recovered.

The provenance model must represent at least:

- `Direct`: one syntax anchor;
- `Composite`: several contributing anchors; and
- `Synthetic`: one or more anchors plus whether the value was generated or recovered.

Composite and synthetic anchor collections are immutable, canonicalized, and deduplicated.
Ordinary named actions inherit their argument origins; they are not automatically synthetic.
Detailed recovery failure stays in diagnostics rather than being duplicated in
`SyntheticReason::Recovered`.

Within one HIR artifact, provenance is keyed logically by a root-relative occurrence path:

```rust
HirStep {
    field: HirField,
    index: u32,
}
```

Singular and present optional fields use index zero; repeated fields use their element index; an
absent optional field has no occurrence. Generated field identity includes the owning target, so
equally named fields on different products remain distinct. Category wrappers are transparent:
the category and its contained member occupy the same path.

These paths identify occurrences within one artifact, not durable identities across revisions.
The physical sidecar is an immutable shared prefix tree:

```rust
pub struct Origins(Arc<OriginNode>);

struct OriginNode {
    origin: Option<Origin>,
    children: Arc<[OriginEdge]>,
}

struct OriginEdge {
    step: HirStep,
    child: Origins,
}
```

Child edges are sorted by `(field, index)`. Prefixing a dependent result creates one edge pointing
to its existing `Origins`; descendant paths are not rewritten. Product construction joins
field-occurrence subtrees under a new root, and an unchanged dependent lowering can reuse its
entire origin subtree. Moving a repeated element only changes the edge carrying its index.

This is ordinary immutable `Arc` sharing, not structural interning, and the origin tree is not part
of semantic HIR identity. The public API continues to expose logical path lookup rather than its
physical nodes.

`Origins::branch` accepts a required root origin and logical `(HirStep, Origins)` children, sorts
the edges, rejects duplicate steps and schema mismatches, and reuses child roots. `origin(path)`
performs total sparse nearest-ancestor lookup. The provenance artifact carries the HIR and syntax
schema fingerprints once rather than repeating them in every anchor.

Origin entries are sparse and inherit by path prefix. Every `Lowered<T>` contains a root origin.
An exact field occurrence may override it; lookup returns the most specific origin on the path,
falling back through ancestors to the required root entry. Consequently:

- a bare value returned by an action can use one composite root origin;
- generated field construction adds precise overrides where source roles are known;
- a dependent lowering prefixes its existing sidecar with the parent field and index;
- recovery can use one synthetic root origin unless it has more precise information; and
- lookup remains total without storing one origin entry per HIR occurrence.

A convenient `.span()` may return the direct range or hull of a composite origin, but the precise
origin API must preserve the individual contributing locations.

Public product builders and category constructors return bare semantic values. They do not invent
source provenance. Generated runtime lowering pairs the semantic result with its occurrence
sidecar:

```rust
Lowered<T> {
    value: T,
    origins: Origins,
}
```

`Lowered<T>` has private fields plus `value()`, `origins()`, `into_value()`, and `into_parts()`.
It deliberately has no `Deref` or generic mapping operation that could preserve invalid HIR paths.
Public construction requires an `Origins` value with a root origin.

Generated construction assigns default origins from selected roles and dependent lowerings. A
named action returns a semantic value by default; its calling lowering context assigns inherited
origins from the action arguments. An explicit provenance-bearing action result may be added where
an action needs finer control. HIR transformations that preserve provenance operate on
`Lowered<T>`, while transformations over `T` deliberately discard it.

Diagnostics are a separate output artifact. They refer to an origin or HIR occurrence until
presentation, then resolve through the latest source-location map. Discarding the provenance
artifact deliberately discards the ability to reconstruct source spans; semantic HIR alone cannot
recover them.

### First-class plan, generated execution

`LoweringPlan::build` produces a complete, inspectable `Hir`. Conceptually the resolved lowering
graph inside it contains:

```text
root target
target definitions
  product fields or category members
  source type
  source selections and patterns
  dependent target references
  action references
  diagnostics and recovery edges
```

The exact Rust data model is internal API to be designed through the builder, not an authoring DSL
made of public struct literals.

The resolved lowering graph is authoritative for:

- duplicate and missing-definition checks;
- field and category validation;
- action-signature consistency;
- recovery and totality checks;
- deterministic code generation;
- inspection, graph rendering, and documentation; and
- later compatibility/version calculations if needed.

The graph is not a runtime program. `Hir::generate` lowers it into direct, specialized Rust
functions and generated HIR types. Runtime execution must not require the builder crate.

Generated HIR source expects its `include!` context to supply the generated AST module under the
explicit local name `syntax`:

```rust
mod generated {
    use example_syntax::ast as syntax;
    include!(concat!(env!("OUT_DIR"), "/hir.rs"));
}
```

Name resolution occurs when the target crate compiles the included source, so `Hir::generate()`
does not accept or infer an external crate path. The emitted code uses recorded generated
identifiers such as `syntax::Member` and `syntax::roles::MemberValue`.

Generated target and field identities are schema-scoped numeric enums. The resolved plan assigns
their discriminants canonically: targets are ordered by string name, and product fields by owning
target plus field name. Category member order remains authored order because matching priority is
semantic. Builder invocation order therefore does not affect generated identities.

The complete canonical resolved plan produces a schema fingerprint carried by serialized HIR,
provenance, and query artifacts. Canonical semantic encoding includes that fingerprint. The
initial compatibility policy is whole-schema invalidation: a fingerprint mismatch is a cache miss
or schema error, never an attempt to interpret numeric identities under a different plan.

## HIR representation decision

**Resolved:** generated HIR uses conventional immutable Rust structs and enums. Reuse belongs to
the incremental lowering/query layer, not to a general HIR interner.

The generated representation must have these properties:

- every product is a language-specific typed struct;
- every non-recursive category is a language-specific typed enum;
- every recursive category root is a typed handle over its language-specific variant enum;
- fields use their generated Rust types and declared cardinalities directly;
- fixed products and category members remain inline;
- repeated fields use `Arc<[T]>`;
- every category in a recursive type family owns an `Arc`-backed root handle;
- recursive fields use that root handle without adding per-edge indirection;
- incremental cache ownership such as `Arc<Lowered<T>>` remains outside the generated value type;
- there is no universal node sum, field-labelled edge array, value arena, runtime cast, or field
  lookup;
- constructing an equal value does not search a global structural cache; and
- distinct lowering queries may construct equal values independently, while the artifact layer may
  share their immutable materialized content allocation by `ContentId`.

The incremental query layer preserves unchanged results and their unchanged dependent values
across revisions. When a query reruns, allocation-independent content identity can provide
semantic output cutoff: an equal result can retain the previous value and avoid invalidating
downstream queries. Pointer identity is neither semantic identity nor a durable cache key.

Content addressing remains required and allocation-independent. Occurrence provenance remains a
parallel artifact, so reusing a semantic result does not fold distinct source occurrences
together.

Generated HIR values do not store content IDs in their product fields or recursive root handles.
Instead, generated types implement deterministic canonical semantic encoding derived from target,
variant, and field identities. Provenance and diagnostics are excluded from that encoding. A
content ID can be computed from any publicly constructed value when required.

The incremental query or artifact entry caches the computed content ID alongside its result.
Semantic output cutoff compares these cached IDs. This keeps hashing caches at the artifact
boundary rather than adding a digest or lazy-cache field to every HIR value.

This keeps storage indirection type-driven rather than universal. A recursive category such as
`Expression` is represented conceptually as:

```rust
pub struct Expression(Arc<ExpressionVariant>);

pub enum ExpressionVariant {
    Call(Call),
    Reference(Reference),
    Integer(Integer),
}

pub struct Call {
    callee: Expression,
    arguments: Arc<[Expression]>,
}
```

`Expression` is the only recursive indirection. Its variants and product fields do not introduce
additional `Arc` layers. Non-recursive singular and optional fields remain `T` and `Option<T>`;
repeated fields remain `Arc<[T]>`.

Generated storage fields are private. Products expose borrowed, cardinality-shaped accessors:

```text
One<T>      -> &T
Optional<T> -> Option<&T>
Many<T>     -> &[T]
```

Syntax-backed targets expose the retained green subtree through their inherent `syntax()`
accessor. A recursive root exposes an explicit borrowed projection of its backing variant enum,
conceptually `expression.variant() -> &ExpressionVariant`, so ordinary exhaustive pattern
matching remains available without exposing the root's `Arc` representation.

Generated products and categories are publicly constructible despite having private storage
fields. This is required for explicit recovery, tests, and later HIR-to-HIR transformations.
Syntax-backed leaves are constructed by generated lowering and remain cloneable, but do not expose
an unrelated public constructor. Public construction must preserve field types, cardinalities,
immutability, and content-identity invariants; it must not require access to generated lowering
internals.

Products use the same contextual construction shape as the grammar builder:

```rust
let call = Call::build(|call| {
    call
        .callee(callee)
        .arguments(arguments)
});
```

The generated builder is type-state checked. Required singular fields must be supplied; optional
fields default to `None`; repeated fields default to empty; fields may be supplied in any order;
and duplicate assignment is rejected at compile time. `build` is infallible because only a
complete builder satisfies its return bound. Concrete builder-state types remain inferred.

A zero-field product uses the contextual `unit()` body and generates a public unit struct with a
`new()` constructor rather than a vacuous type-state builder. `unit()` describes storage shape;
the language-defined target name and its category recovery policy supply meanings such as
`ErrorExpression`, `Null`, or `Continue`.

Categories expose contextual member constructors derived from their string-named targets:

```rust
let expression = Expression::call(call);
let item = Item::binding(binding);
```

For a recursive category, the constructor places the generated variant in the category root's
`Arc`; for a non-recursive category, it directly constructs the enum variant. A recursive
category named `Expression` exposes its backing `ExpressionVariant` through `variant()`.
Generation does not add implicit `From<Member>` conversions: explicitly naming the receiving
category keeps transitions visible and remains unambiguous when one target belongs to several
categories.

The first generated lowering functions are direct and query-neutral. Each target becomes one
concrete Rust function, dependent targets are ordinary direct function calls, and only the typed
root entry point is public. A small `LoweringContext` carries provenance construction and later
action and diagnostic state; it contains no plan interpreter, dynamic target lookup, action
registry, or generic semantic value representation.

Stage 4 does not claim incremental subtree reuse. Stage 6 composes the direct generated functions
inside language-owned resolvers after the independent query contract is approved, rather than
baking a provisional cache API into the lowering runtime.

The current CST red/green representation remains specialized to syntax. Its header-plus-tail
allocation pattern was successfully reproduced for HIR in the spike, but it is not generalized
into a shared HIR runtime. Targeted interning of a measured scalar or collection may be introduced
later as an optimization; it is not part of the generated HIR contract.

The isolated evidence is recorded in `spikes/hir-storage/README.md`. The conventional candidate
used smaller handles, was faster for cold construction and direct access, and made incremental
ownership explicit. The hybrid saved memory for repeated variable values, but that additional
canonicalization was not judged sufficient to justify storage-owned interning.

## Incremental compiler layer

Incrementality is a separate reusable layer from HIR lowering. Neither should require the other:

- a language may use generated lowering without the incremental artifact engine;
- a resolver may create artifacts unrelated to HIR; and
- persistence adapters must not leak into lowering or syntax crates.

The core execution contract should support:

- stable typed entity identities with immutable revisioned artifact values;
- caller-supplied root query inputs and revisioned external-service observations;
- typed resolvers which query artifact entities and return artifact entities;
- automatic recording of the artifact reads made by each resolution;
- recursive validation of prior dependencies;
- semantic output cutoff, so an unchanged result prevents dependent recomputation;
- diagnostics represented as outputs separate from semantic artifacts;
- implementation-version invalidation;
- structured cycle reporting;
- type-defined incremental content identity;
- optional deterministic artifact codecs supplied by persistable value types; and
- a storage trait supporting in-memory and persistent implementations.

These are required behaviors, not an endorsement of the current prototype API.

`Entity<T>` is the stable typed identity of one graph node. In each compiler revision that entity
resolves to an immutable `T` value with a `ContentId`. Re-resolution never mutates a stored value:
it creates or reuses immutable content and publishes a new revisioned
`EntityId -> ContentId` association. Source, AST, HIR, diagnostics, source locations, and later
language-specific results use this same model.

A resolver invocation owns stable output entity identities derived from its invocation identity and
output positions. When a dependency is invalidated, pulling an output reruns its producer and
compares the newly produced content with the content observed in the prior revision. The dependency
and production graph is conceptually:

```text
ResolvedSource entity
        |
      load
        `-> LoadedSource entity
                    |
                  parse
                    +-> AST entity
                    `-> Diagnostics entity

AST entity
    |
  lower
    +-> HIR entity
    `-> Diagnostics entity
```

Each completed resolution leaves an immutable memo record containing the resolver definition and
implementation version, each dependency entity with the content observed during that run, and each
stable output entity with its produced content:

```text
ParseMemo {
    resolver:     Parse @ implementation-version,
    dependencies: [LoadedSource L1 @ content C1],
    outputs:      [AST A1 @ content C2, Diagnostics D1 @ content C3],
}
```

Resolution memos are internal labelled hyperedges, not first-class artifact entities:

```text
LoadedSource L1 @ C1 --[Parse memo]--+--> AST A1 @ C2
                                     `--> Diagnostics D1 @ C3
```

Two distinct source entities can produce distinct AST entity identities whose current values share
the same structural AST content allocation. Entity identity preserves graph position; content
identity provides value sharing and output cutoff. The lowering resolver depends on its AST entity
and the `ContentId` it observed, not on a parse memo object. If parsing reruns but that AST entity
resolves to the same content, lowering remains green even when diagnostics changed.

A persistence backend may encode and content-address a memo for integrity, sharing, and
reconstruction, but that object identity is a storage detail. Resolvers cannot query resolution
memos as artifacts. Artifact content does not embed its resolution memo or producer identity, and
the core does not require a content-address cycle or public resolution-memo identity.

There is therefore no separate key/value input family or compiler-owned root-binding map for
externally supplied values. The root caller passes the exact `InputValue` required by its query.
Mutable external state is observed through typed services and tracked dependency keys; resolvers
turn those observations into ordinary artifact entities. This keeps external state in the same
dependency model without introducing another stored-value or dependency-edge family.

Incremental identity and persistence are separate typed capabilities. Every artifact value
provides the content identity used to address its immutable value version and for output cutoff. A
value opts into persistence separately by providing a deterministic codec which can reconstruct it
from stored bytes. `ValueIdentity` is the shared identity contract for artifact values, resolved
entity handles, inline scalars, and composite values:

```rust
trait ValueIdentity {
    fn value_id(&self) -> ValueId;
}

trait Artifact: ValueIdentity + Clone + Send + Sync + 'static {
    type Persistence: ArtifactPersistence<Self>;

    const SCHEMA_ID: SchemaId;

    fn content_id(&self) -> ContentId;
}

impl ValueIdentity for Source {
    fn value_id(&self) -> ValueId {
        ValueId::artifact(Self::SCHEMA_ID, self.content_id())
    }
}

trait PersistableValue: ValueIdentity + Clone + Send + Sync + 'static {
    const CODEC_ID: CodecId;

    fn encode(&self) -> Vec<u8>;
    fn decode(bytes: &[u8]) -> Result<Self, DecodeError>;
}

trait PersistableArtifact: Artifact + PersistableValue {}
```

Rust coherence does not permit these artifact implementations to be blanket implementations: they
would overlap with the framework's scalar and typed-entity implementations. The `Artifact`
supertrait expresses the required value-identity invariant, and the planned `Artifact` derive emits
the corresponding `ValueIdentity`, `InputValue`, and `OutputValue` implementations together.
Handwritten artifact types implement that same group explicitly.

Artifact persistence is an explicit sealed descriptor rather than an inferred trait capability.
The derive selects `Transient` by default; `#[artifact(persistable)]` selects `Durable` and compiles
only when the artifact also implements `PersistableValue`. Handwritten `Artifact` implementations
set the same associated type directly. Internally, `Transient` supplies no artifact codec while
`Durable` supplies one typed codec containing the declared `CodecId` and functions which delegate
to that artifact's `PersistableValue` implementation. The same codec object supplies artifact
record encoding, hydration, and the leaf codec identity used by recursive output persistence, so
those operations cannot select inconsistent versions. This keeps identity independent of
persistence and avoids runtime trait probing or a manual compiler codec catalogue.

`ValueId` is a typed, domain-separated deterministic identity suitable for equality, hashing, and
canonical ordering. `SchemaId` is the durable identity of an artifact kind's incremental-value
semantics. A raw artifact value combines `T::SCHEMA_ID` with its `ContentId`; an `Entity<T>`
combines the same schema with its stable `EntityId`. These are deliberately different identities:
one names immutable content and the other names a revisioned graph node. Inline scalar
implementations use framework-defined domains and encode their canonical value, `Option<T>`
distinguishes `None` from a tagged child identity, tuples combine their member identities in field
order, and collections apply their declared sequence or set semantics. Equal `ValueId`s mean equal
incremental values within the same value family.

Every framework-defined inline scalar which implements `OutputValue` also implements
`PersistableValue`. Unit uses an empty encoding, booleans use exactly one zero-or-one byte,
integers use their fixed-width little-endian representation, strings use UTF-8, and byte slices use
their bytes directly. Fixed-width decoders reject non-canonical lengths, boolean decoding rejects
other byte values, and distinct numeric types declare distinct `CodecId`s. `String` and `Arc<str>`
share both semantic and UTF-8 codec identities because their allocation strategy is not part of
the value or its persisted representation.

Neither `SchemaId` nor `ValueId` contains or persists Rust's host-build `TypeId` or `type_name`.
Generated AST and HIR artifacts can use their generated schema fingerprints as `SCHEMA_ID`.
Handwritten artifacts use an explicit stable schema name and semantic version:

```rust
#[derive(Clone, Artifact)]
#[artifact(schema = "example/source", version = 1)]
struct Source {
    text: std::sync::Arc<str>,
}
```

The derive hashes a framework artifact-schema domain, the declared schema name and version, and an
identity-relevant structural fingerprint. That fingerprint covers field order and types, enum
variants and discriminants, and identity attributes. A structural change therefore changes
`SCHEMA_ID` automatically; the author increments `version` for a semantic identity change which
does not alter the Rust structure.

The `schema` argument is mandatory. The derive does not silently incorporate `module_path!()` or
`type_name()`, so moving or renaming a Rust type does not accidentally invalidate durable
identities, while two intentionally distinct artifact kinds with identical structure remain
distinct. Advanced artifact types may implement the artifact and value-shape traits manually.

`SchemaId` changes when the artifact's identity-affecting structure or semantics change. It is
separate from a resolver implementation version, which changes when resolution behavior changes,
and from any persistence-codec version, which governs stored encoding rather than incremental
value equality. `PersistableValue::CODEC_ID` identifies that encoding independently; changing
canonical persisted bytes requires a new codec identity without changing the artifact's semantic
schema or content identity.

`Clone` is the value-access contract: the engine owns cached immutable artifact values and returns
`T` directly when an entity is loaded. Artifact authors make that clone appropriately cheap,
normally by placing variable-sized storage behind `Arc`. The content identity remains structural;
it never uses an `Arc` allocation address.

The public entity is only the typed stable graph handle:

```rust
struct Entity<T: Artifact> {
    id: EntityId,
    marker: std::marker::PhantomData<fn() -> T>,
}

impl<T: Artifact> ValueIdentity for Entity<T> {
    fn value_id(&self) -> ValueId {
        ValueId::entity(T::SCHEMA_ID, self.id)
    }
}
```

`Entity<T>` contains neither `T` nor a `ContentId`; it is cheap to copy or clone. Resolution memos,
invocation arguments, and durable references between artifacts store these handles. The active
compiler context resolves an entity in the current read revision:

```text
entity state:
    EntityId -> producer + revision-owned (ContentId, Arc<immutable value allocation>)

content interner:
    (SchemaId, ContentId) -> Weak<immutable value allocation>

producer index:
    (SchemaId, EntityId) -> stable producer invocation
```

Several entities may resolve to the same content allocation. Invalidating an entity marks its
current resolution dirty but never deletes or mutates an older content value. A read session pins
the revision used by `load(entity)`, so an older session can continue observing the prior content
after a newer revision re-resolves the same entity identity. “Invalidate an entity” is therefore
shorthand for invalidating its cached `EntityId -> ContentId` resolution; the `EntityId` itself
remains stable and valid.

`Compiler` strongly owns only its current revision. Each read session and in-progress operation
retains an `Arc` to the immutable revision it observes. A successful mutation atomically replaces
the compiler's current revision; the prior revision remains alive only while one of those pinned
references exists and is otherwise reclaimed normally. The core keeps no unbounded in-memory
revision history. Retaining or enumerating durable historical snapshots is a separate
persistence-adapter policy and does not keep their revisions resident in the compiler.

Content ownership distinguishes the authoritative record for `(SchemaId, ContentId)` from a
hydrated `Arc<T>` allocation cached for `load`. A durable store may own an encoded authoritative
record while its decoded allocation is freely discardable and reconstructable. An in-memory store
may instead own the `Arc<T>` itself, particularly for a non-persistable artifact; that allocation
is authoritative data rather than an evictable hydration cache entry. Consequently, ordinary cache
eviction applies only to hydrated allocations which another authoritative representation can
reload. Reclaiming authoritative content requires separate reachability and retention rules and
must not be disguised as LRU cache eviction.

Reloadable hydrated allocations use a content-addressed weak interner keyed by
`(SchemaId, ContentId)` together with a configurable bounded strong LRU. The weak entry preserves
whole-allocation sharing while any caller still holds the `Arc<T>`. The LRU keeps recently hydrated
allocations hot; eviction drops only the cache's strong reference and never affects an active
caller. A later load first upgrades the weak entry and otherwise rehydrates from the authoritative
store. Authoritative in-memory-only allocations are excluded because no independent representation
can reconstruct them. The stored encoded length is the initial weight approximation for reloadable
content, while the concrete default budget remains an implementation benchmarking choice.

Authoritative in-memory content uses revision-scoped ownership rather than LRU retention. Every
clean entity binding in the current revision retains its content record, pinned older revisions
retain the records required by their snapshots, and in-flight production retains newly created
content until its success or failure is settled. A dirty binding need retain only its previous
`ContentId`, because loading it must rerun its producer before accessing content. Resolution memos
do not retain authoritative content; unavailable output content makes durable memo reuse a cache
miss. Once no live revision, clean binding, or in-flight operation retains an in-memory content
record, it may be reclaimed. Implementations may express this with revision-scoped leases or
reference counts without changing the public `EntityId -> ContentId` model. Durable stores apply
their separately accepted reachability and compaction policy.

Output shape and resolved representation are related by `OutputValue`:

```rust
trait OutputValue: ValueIdentity + Clone + Send + Sync + 'static {
    type Persistence: OutputPersistence<Self>;

    const SHAPE_ID: ShapeId;

    type Resolved: ValueIdentity + Clone + Send + Sync + 'static;

    #[doc(hidden)]
    fn materialize(
        self,
        materializer: &mut OutputMaterializer<'_>,
    ) -> Result<Self::Resolved, ResolveError>;
}

struct Output<O: OutputValue> {
    value: O,
}

impl<O: OutputValue> Output<O> {
    fn new(value: O) -> Self {
        Self { value }
    }
}
```

A resolver constructs `Output<O>` from the ordinary values it produced. After the resolver returns
successfully, the engine materializes that output shape: entity-backed artifacts become handles,
while scalar-like values remain inline.

```rust
impl OutputValue for Ast {
    type Persistence = ArtifactOutput;

    const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);

    type Resolved = Entity<Self>;

    fn materialize(
        self,
        materializer: &mut OutputMaterializer<'_>,
    ) -> Result<Self::Resolved, ResolveError> {
        materializer.artifact(self)
    }
}

impl OutputValue for bool {
    type Persistence = InlineOutput;

    const SHAPE_ID: ShapeId = ShapeId::BOOL;

    type Resolved = bool;

    fn materialize(
        self,
        _: &mut OutputMaterializer<'_>,
    ) -> Result<Self::Resolved, ResolveError> {
        Ok(self)
    }
}

impl OutputValue for u32 {
    type Persistence = InlineOutput;

    const SHAPE_ID: ShapeId = ShapeId::U32;

    type Resolved = u32;
}
```

Output shapes compose structurally. The core generates tuple implementations through its supported
arities. `Many<T>` preserves order and multiplicity, while `Set<T>` canonicalizes by stable
incremental identity and removes duplicate members. Both are immutable and cheaply cloned:

```rust
#[derive(Clone)]
struct Many<T>(std::sync::Arc<[T]>);

#[derive(Clone)]
struct Set<T>(std::sync::Arc<[T]>);

impl<A: OutputValue, B: OutputValue> OutputValue for (A, B) {
    type Persistence = CompositeOutput;

    const SHAPE_ID: ShapeId = ShapeId::tuple(&[A::SHAPE_ID, B::SHAPE_ID]);

    type Resolved = (A::Resolved, B::Resolved);
}

impl<T: OutputValue> OutputValue for Many<T> {
    type Persistence = CompositeOutput;

    const SHAPE_ID: ShapeId = ShapeId::many(T::SHAPE_ID);

    type Resolved = Many<T::Resolved>;
}

impl<T: OutputValue> OutputValue for Set<T> {
    type Persistence = CompositeOutput;

    const SHAPE_ID: ShapeId = ShapeId::set(T::SHAPE_ID);

    type Resolved = Set<T::Resolved>;
}
```

`Many<T>` implements `ValueIdentity` by combining member identities in their supplied order,
including repetitions. `Set<T>::from_iter` requires `T: ValueIdentity`, sorts by `ValueId`, removes
equal identities, and stores the resulting canonical slice; its identity depends only on that
membership. The same construction works for raw artifact values and resolved entity handles.

For example, `Output<Ast>` contains the produced `Ast`, while successful invocation returns
`Entity<Ast>`. `Output<(Ast, bool)>` contains `(Ast, bool)` and resolves to
`(Entity<Ast>, bool)`. `Output<Many<Ast>>` resolves to `Many<Entity<Ast>>`, and
`Output<Set<Ast>>` resolves to a canonically ordered, duplicate-free `Set<Entity<Ast>>`.

`ValueIdentity` supplies stable incremental identity, while each `OutputValue` implementation
supplies the engine's recursive materialization behavior and selects one sealed persistence
descriptor for its resolved shape. Entity-backed produced leaves are content-addressed and
interned, then associated with the stable output entity identities owned by that resolver
invocation; inline leaves retain their canonical scalar identity. On a rerun the output entity IDs
remain stable while their revisioned `ContentId`s may change. Materialization happens only after
the complete resolver returns `Ok(Output<O>)`, and the engine publishes the resolution memo only
after the entire shape materializes successfully. A resolver error therefore cannot expose a
partial output.

Output persistence is all-or-nothing for the complete resolved shape. `InlineOutput` delegates to
the leaf's `PersistableValue` codec, `ArtifactOutput` records the stable `EntityId` only when the
artifact selects `Durable`, and `CompositeOutput` recursively frames framework-owned `Option`,
tuple, `Many`, and `Set` shapes. `Transient` remains available for unsupported custom shapes. A
transient leaf makes its enclosing output transient, so the output remains valid in memory but must
be recomputed after restart.

Input shape and resolved representation are described separately by `InputValue` because inputs
also have selection and aggregation semantics:

```rust
trait InputValue: Clone + Send + Sync + 'static {
    const SHAPE_ID: ShapeId;

    type Resolved: ValueIdentity + Clone + Send + Sync + 'static;
}

struct Input<I: InputValue> {
    resolved: I::Resolved,
}

impl<I: InputValue> Input<I> {
    fn get(&self) -> &I::Resolved {
        &self.resolved
    }

    fn into_inner(self) -> I::Resolved {
        self.resolved
    }
}
```

Entity-backed and inline leaves mirror their output representations:

```rust
impl InputValue for Ast {
    const SHAPE_ID: ShapeId = ShapeId::artifact(Self::SCHEMA_ID);

    type Resolved = Entity<Self>;
}

impl InputValue for bool {
    const SHAPE_ID: ShapeId = ShapeId::BOOL;

    type Resolved = bool;
}

impl InputValue for u32 {
    const SHAPE_ID: ShapeId = ShapeId::U32;

    type Resolved = u32;
}
```

The core generates tuple implementations through the same supported arities and composes optional
selection structurally:

```rust
impl<A: InputValue, B: InputValue> InputValue for (A, B) {
    const SHAPE_ID: ShapeId = ShapeId::tuple(&[A::SHAPE_ID, B::SHAPE_ID]);

    type Resolved = (A::Resolved, B::Resolved);
}

impl<T: InputValue> InputValue for Option<T> {
    const SHAPE_ID: ShapeId = ShapeId::option(T::SHAPE_ID);

    type Resolved = Option<T::Resolved>;
}

impl<T: InputValue> InputValue for Many<T> {
    const SHAPE_ID: ShapeId = ShapeId::many(T::SHAPE_ID);

    type Resolved = Many<T::Resolved>;
}

impl<T: InputValue> InputValue for Set<T> {
    const SHAPE_ID: ShapeId = ShapeId::set(T::SHAPE_ID);

    type Resolved = Set<T::Resolved>;
}
```

`ShapeId` is a stable, domain-separated description of value shape rather than a concrete value
identity. Artifact leaves use `Artifact::SCHEMA_ID`; framework scalar and wrapper families have
built-in domains; tuples combine their element shapes in order. Corresponding input and output
shapes deliberately derive the same `ShapeId`, allowing `O::Resolved` to feed `Input<O>` directly.

Both collection shapes are explicitly supplied by the code invoking the query; the engine does not
discover either from an ambient scope or a global population. `Many<T>` identity includes member
order and multiplicity. `Set<T>` identity includes only its canonical membership, so adding or
removing a member selects a different aggregate resolution while reordering or repeating members
does not.

Input leaves use the same incremental identities and representations as materialized output
leaves. This lets the `O::Resolved` returned by a successful invocation feed a compatible
`Input<O>` without changing entity or scalar identity while keeping input-only selection semantics
out of `OutputValue`.

When an artifact contains an `Entity<T>`, that field contributes the referenced entity's typed
logical identity to the containing artifact's content identity. Identity calculation does not
hydrate or hash the entity's current value:

```text
ResolvedSource content ID =
    hash(
        ResolvedSource schema,
        source entity ID,
        resolved-path entity ID,
    )
```

The artifact schema domain-separates the field types and layout. Equal typed entity handles
therefore make equal contributions regardless of whether either value is currently loaded.
Replacing a referenced handle changes the containing artifact's identity. Re-resolving the same
child entity to new content does not rewrite the containing artifact; a resolver that loads that
child records `(EntityId, observed ContentId)` as its own dependency and is revalidated when the
child is invalidated.

The core provides an `Artifact` derive and canonical field-hashing support for the accepted
language-independent field families, including primitives, ordered collections, `Arc<T>`, and
`Entity<T>`. `Arc<T>` hashes the structural value of `T`, never the allocation address;
`Entity<T>` hashes its typed entity identity, never the loaded `T`. Custom fields can implement
`ValueIdentity` explicitly. Identity support does not imply a persistence codec:
`PersistableValue` remains a separate opt-in capability for ordinary values, and
`PersistableArtifact` marks values which have both artifact and persistence semantics.

The in-memory core accepts either kind. On a fresh engine, a non-persistable dependency must be
regenerated to recover its current immutable value and `ContentId`; if that content identity is
unchanged, output cutoff can still preserve a persistable dependent. Generated AST views are the
motivating case: their structural identity comes from the AST layer and
`Syntax::non_trivial()`, while their live `SharedEditor` is reconstructed by parsing rather than
serialized. Generated HIR and later artifacts may opt into deterministic persistence independently.
The prototype's `CanonicalValue` combines these responsibilities and therefore is not the accepted
contract.

A query is identified by its complete input and output shape:

```rust
trait QueryShape {
    const QUERY_ID: QueryId;

    type Input: InputValue;
    type Output: OutputValue;
}

struct Query<I: InputValue, O: OutputValue>(
    std::marker::PhantomData<fn(I) -> O>,
);

impl<I, O> QueryShape for Query<I, O>
where
    I: InputValue,
    O: OutputValue,
{
    const QUERY_ID: QueryId = QueryId::new(I::SHAPE_ID, O::SHAPE_ID);

    type Input = I;
    type Output = O;
}
```

A `QueryId` domain-separates its input and output positions. It is the durable query-shape identity
stored in resolution memos. The in-process registry may also index by Rust `TypeId` for efficient
dispatch, but no host-build `TypeId` is persisted. Because registration permits one resolver per
exact input/output shape, no additional resolver-name string participates in query identity.
Resolver implementation version remains a separate memo field.

One concrete invocation combines `Query::QUERY_ID` with the `ValueIdentity` of its resolved input.
An artifact input therefore contributes its stable `EntityId`, not its current `ContentId`, so the
same invocation identity survives revisions of that entity:

```text
InvocationId =
    hash(
        query-invocation domain,
        Query::QUERY_ID,
        I::Resolved value identity,
    )
```

Fixed output entity identities derive from `InvocationId` plus their structural output path. The
collection shape extends that path according to its declared semantics:

```text
single artifact leaf:
    hash(InvocationId, output path)

Many artifact leaf:
    hash(InvocationId, output path, sequence index)

Set artifact member:
    hash(InvocationId, output path, produced member ValueId)
```

`Many<T>` is positional because order and multiplicity are semantic. Updating the value at an
existing position preserves that output entity ID and changes its revisioned content; inserting
before a position changes the identities of the shifted suffix. `Set<T>` is value-keyed because
membership is semantic: discovery order and duplicates do not matter, an unchanged member retains
its entity identity, and changing a member removes one entity and introduces another. These rules
apply recursively to artifact leaves inside tuple and collection members; inline scalar leaves
remain inline.

An `Option<T>` reserves its structural output path. `None` has no resolved entity in that revision;
a later `Some` uses the same reserved entity identity. If a domain needs collection members whose
logical identities remain stable while their content changes independently, it should issue one
query per stable domain key rather than encode those objects as an unkeyed `Many<T>` or
value-defined `Set<T>`.

A compiler registers at most one resolver for each exact `Query<I, O>`. A resolver may return
several artifact kinds together, and different query shapes may produce the same artifact kind.
`Input<I>` is the query's typed parameter and `Output<O>` is its typed result. This is one
resolution rule per query shape, not one entity instance: there may be any number of immutable
content versions and stable entity identities of each artifact kind.

`Output::new(value)` declares that the current resolver produced `value`. Materialization assigns
artifact entities from the current invocation's structural output paths and records those
artifacts as owned by that invocation. `Output::forward(resolved)` instead returns an
already-resolved output unchanged. It preserves every existing entity identity and producer and
does not stage duplicate artifacts for the forwarding invocation. Both forms retain the declared
`Output<O>` query shape: forwarding is an execution choice, not a second query type.

This lets a caller-defined root resolver preserve a static public query shape while composing
lower-level queries:

```rust
async fn executable(
    input: Input<BuildRequest>,
) -> Result<Output<Executable>, ResolveError> {
    let objects = invoke::<Query<BuildRequest, Set<ObjectCode>>>(
        input.into_inner(),
    ).await?;
    let executable = invoke::<Query<Set<ObjectCode>, Executable>>(objects).await?;
    Ok(Output::forward(executable))
}
```

The link invocation remains the producer of the executable. The root invocation records the
nested resolution as a dependency and may memoize the forwarded entity handle, but it neither
loads the artifact nor rematerializes it. The same distinction applies uniformly to inline
scalars, tuples, options, `Many`, and `Set`: produced values are materialized recursively, while
forwarded resolved values are returned as a whole.

```rust
async fn parse(
    input: Input<Source>,
) -> Result<Output<(Ast, Diagnostics)>, ResolveError>;

async fn lower(
    input: Input<Ast>,
) -> Result<Output<(Hir, Diagnostics)>, ResolveError>;

async fn imports(
    input: Input<Hir>,
) -> Result<Output<Many<ModuleRequest>>, ResolveError>;

async fn codegen(
    input: Input<Hir>,
) -> Result<Output<ObjectCode>, ResolveError>;

async fn link(
    input: Input<Set<ObjectCode>>,
) -> Result<Output<Executable>, ResolveError>;
```

The parse and lowering resolvers above have distinct keys even though they both emit
`Diagnostics`:

```rust
type ParseQuery = Query<Source, (Ast, Diagnostics)>;
type LowerQuery = Query<Ast, (Hir, Diagnostics)>;
```

Two resolvers may also have the same complete output shape when their input shapes differ, such as
`Query<Source, Diagnostics>` and `Query<Ast, Diagnostics>`. Registration rejects only a second
resolver for the same complete query shape.

Resolvers are ordinary stable runtime definitions assembled once when a compiler instance is
created. They are not generated in `build.rs`, and the definition set does not change from one
revision to the next. `QueryShape` owns the constrained input and output shapes, so the resolver
does not repeat them as associated types. It contributes only its concrete operational error type:

```rust
trait Resolver<Q: QueryShape> {
    type Error: std::error::Error + Send + Sync + 'static;

    type Future: std::future::Future<
        Output = Result<Output<Q::Output>, Self::Error>,
    > + Send + 'static;

    fn resolve(
        &self,
        input: Input<Q::Input>,
    ) -> Self::Future;
}
```

Ordinary async functions with the accepted fallible shape implement `Resolver` through a blanket
adapter:

```rust
impl<F, Fut, I, O, E> Resolver<Query<I, O>> for F
where
    I: InputValue,
    O: OutputValue,
    E: std::error::Error + Send + Sync + 'static,
    F: Fn(Input<I>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<
        Output = Result<Output<O>, E>,
    > + Send + 'static,
{
    type Error = E;
    type Future = Fut;

    fn resolve(&self, input: Input<I>) -> Self::Future {
        self(input)
    }
}
```

The explicit future type preserves the ordinary `async fn` authoring form while allowing the
registry to require thread-migratable resolver futures on stable Rust. Stable `AsyncFn` bounds
cannot yet name their call-future associated type to add the required `Send` bound. Resolver
closures which retain state clone owned state into their returned async block; lending async
closures are not part of the initial registration contract.

The query parameter gives the resolver its semantic routing key and also satisfies Rust's coherence
rules by constraining `I`, `O`, and the function result's `E`. It is inferred at registration
rather than written by a compiler author:

```rust
let mut builder = Compiler::builder();

builder.resolver(parse);
builder.resolver(lower);
builder.resolver(imports);
builder.resolver(codegen);
builder.resolver(link);
```

An unqualified registration receives an ephemeral implementation identity. Its successful memos
remain incrementally reusable within the current compiler process but are not accepted from durable
storage after restart. To opt a resolver into durable reuse, the application uses one of these forms
instead of that resolver's unqualified call:

```rust
builder.resolver(parse).version(3);

builder
    .resolver(lower)
    .fingerprint(generated_lowering::FINGERPRINT);
```

Resolver registration exists only on `CompilerBuilder`. `build` freezes both the typed service
registry and the resolver registry before returning a fully usable `Compiler`. The resulting
compiler exposes runtime operations such as `invoke` and `mutate`, but no configuration methods;
there is no partially configured compiler phase after `build`.

`build` rejects duplicate registrations rather than applying order-dependent replacement. At most
one service registration may exist for each concrete service type, and at most one resolver may
exist for each exact `Query<I, O>` shape. A service's configuration belongs to its single
registration; selecting different resolver behavior requires a different query shape. Duplicate
type names may appear in diagnostics, while typed service identity and the shape-derived `QueryId`
remain the actual routing keys.

Both forms produce an internal `ImplementationId`. A numeric version is domain-separated by the
query identity:

```text
ImplementationId =
    hash(
        resolver-implementation domain,
        Query::QUERY_ID,
        declared version,
    )
```

A generated fingerprint supplies the corresponding stable implementation material directly and
is still domain-separated by `Query::QUERY_ID`. Generated grammar, lowering-plan, and generator
contract changes must affect their fingerprints. Authors bump a numeric version when handwritten
resolver behavior or an untracked dependency changes. The framework does not attempt to derive
durable implementation identity from function pointers, Rust `TypeId`, or compiler output.

This policy is safe by default: forgetting a version sacrifices cross-process reuse rather than
accepting a stale durable memo. The registration builder may expose further implementation metadata
later, but resolver names do not participate in identity.

Registration erases each concrete `Resolver::Error` into the framework's `ResolveError`. Root and
nested invocation therefore return `Result<O::Resolved, ResolveError>` without encoding the
registered resolver implementation type in `Query<I, O>`. Error erasure, context chains, source
formatting, and downcasting use `anyhow` rather than a parallel framework-specific implementation.
`ResolveError` is only the cheaply cloned public boundary:

```rust
#[derive(Clone)]
struct ResolveError(std::sync::Arc<anyhow::Error>);
```

Resolvers and the engine still define concrete error types. Registration converts a resolver's
error into `anyhow::Error` and attaches its query context; missing-registration, dependency-cycle,
and storage failures enter through the same boundary as their own concrete engine error types.
`ResolveError` delegates inspection such as `is`, `downcast_ref`, and error-chain traversal to
`anyhow::Error`. An infallible resolver uses `std::convert::Infallible`.

Language diagnostics remain successful output values rather than resolver errors. A parser or type
checker can therefore return a recovered artifact plus diagnostics, cache both, and allow semantic
dependents to consume only the recovered artifact. `Resolver::Error` is reserved for a failure to
produce the query's required output shape.

Each `Query<I, O>` names one direct resolver edge. The engine does not interpret it as a request to
search for and synthesize an arbitrary path from `I` to `O`. Composition occurs when a running
resolver invokes one or more other typed queries; those child resolvers may recursively invoke
queries of their own.

`Input<I>` remains the materialized parameter of the current query; it does not also carry the
engine. Query invocation instead follows the grammar builder's ambient-context style. A root call
is made through the compiler, while a resolver uses the free `invoke` function established in its
ambient resolution context:

```rust
compiler
    .invoke::<Query<Source, Ast>>(source_entity)
    .await?;

let hir = invoke::<Query<Ast, Hir>>(ast_entity).await?;
```

Both forms name the complete direct-edge shape. Invocation accepts `I::Resolved`. Entity-backed
input leaves are typed handles to stable artifact graph identities, while scalar-like leaves remain
inline. For entity-backed leaves, the structural mapping is:

```text
T          -> Entity<T>
Option<T>  -> Option<Entity<T>>
(A, B)     -> (Entity<A>, Entity<B>)
Many<T>    -> an ordered Many<Entity<T>>
Set<T>     -> a canonical Set<Entity<T>>
```

Successful results expose `O::Resolved`: entity-backed leaves are typed handles and scalar-like
leaves remain inline. One query's result can therefore be passed directly to a compatible child
query. For `Many<T>` and `Set<T>`, the invoking code passes the complete collection as the query
argument; `invoke` does not select matching `T` values itself.

`Input<I>` is deliberately a thin owned wrapper. `get` borrows the resolved argument and
`into_inner` extracts it; neither operation hydrates artifact entities or performs hidden I/O.
Loading is contextual and explicit. Inside a resolver, the ambient context maps a handle back to a
cheap clone of its immutable value:

```rust
async fn parse(
    input: Input<Source>,
) -> Result<Output<(Ast, Diagnostics)>, ResolveError> {
    let source_entity: Entity<Source> = input.into_inner();
    let source: Source = load(source_entity).await?;
    let (ast, diagnostics) = parser::parse(&source);

    Ok(Output::new((ast, diagnostics)))
}
```

The asynchronous boundary permits producer resolution and durable content hydration. It does not
change entity identity or move the sole immutable value allocation out of the engine's cache.
`load(entity)` uses the ambient read session's pinned revision: if that entity is dirty in the
revision being evaluated, the engine first pulls its associated producer and then hydrates the
resulting `ContentId`. Scalars and tuples are extracted through the same two foundational methods,
while `Many` and `Set` expose iteration on their resolved collection values. Specialized
conveniences such as `Input<T>::entity()` for `T: Artifact` can be added later without changing
this contract.

A root caller passes a stable scalar key such as a module ID, source-unit ID, or project-relative
path directly when invoking the query which resolves it. It may instead pass an `Entity<T>` returned
by an earlier query. The supplied input set determines the query instances to pull; the compiler
does not discover them through a global root map. When an entity is passed, its handle retains the
same logical identity across revisions while the read scope determines which revisioned content is
observed.

The public multi-operation read scope is an asynchronous callback rather than a retained session
handle:

```rust
async fn read<F, R>(&self, callback: F) -> R
where
    F: AsyncFnOnce() -> R;
```

For example:

```rust
let (symbols, diagnostics) = compiler
    .read(async || {
        let symbols =
            invoke::<Query<Module, Symbols>>(module).await?;
        let diagnostics =
            invoke::<Query<Module, Diagnostics>>(module).await?;

        Ok((symbols, diagnostics))
    })
    .await?;
```

`read` pins the current revision and polls the callback future inside its ambient context. Free
`invoke` and `load` operations use that pinned context, and no public read-session handle can escape
the callback. The callback is a structured scope: all ambient work must complete before it returns.
Tasks may move invocation futures to another executor task only when the callback joins them before
completion. When the callback finishes, the context closes and releases its revision; an escaped
future cannot retain the revision and returns a scoped-context error if subsequently polled. For
one root query, `compiler.invoke::<Query<I, O>>(input).await` remains a convenience whose internal
scope stays open until that invocation finishes.

`read` is transparent over the callback's output. Pinning the already-current revision and
installing its ambient scope are infallible, so the method does not impose another error family.
Callbacks commonly return `Result` because `invoke` and `load` are fallible, while an infallible
inspection may return a plain value.

Read scopes provide snapshot isolation without taking a global read lock. A mutation may publish a
new current revision while a callback remains active; every ambient `invoke` and `load` in that
callback continues observing the revision pinned when `read` began. This is also true when the
callback explicitly awaits `compiler.mutate(...)`: there is no read-your-write transition inside
the existing scope. A subsequent read scope observes the newly published revision. Editor and
watcher mutations therefore need not wait for ongoing compilation reads.

Module and source resolution are applications of the generic artifact model, not built-in compiler
semantics. A language commonly makes a source value a cheap immutable clone:

```rust
#[derive(Clone)]
struct Source(std::sync::Arc<SourceInner>);
```

Its `Artifact` identity and optional persistent encoding are derived from `SourceInner`, not the
`Arc` address. A language or compiler application may then define an enrichment artifact such as:

```rust
struct ResolvedSource {
    source: Entity<Source>,
    resolved_path: Entity<ResolvedPath>,
}

struct LoadedSource {
    source: Entity<ResolvedSource>,
    bytes: std::sync::Arc<[u8]>,
}
```

`ResolvedSource` is a semantic superset of `Source`, represented by composition rather than
mutation or Rust inheritance. A `Query<Source, ResolvedSource>` resolver may invoke a
language-defined `Query<ModuleId, ResolvedPath>` and produce a new immutable enrichment value for
its stable output entity.
The `ResolvedSource` content stores stable references to its source and resolved-path entities.
When either referenced entity is re-resolved, consumers which load that child are revalidated
against its new `ContentId`; the reference itself need not be rewritten or copied.

A language or application then supplies `Query<ResolvedSource, LoadedSource>`. Its resolver loads
the current resolved path and reads through an application-owned filesystem service. The singular
`Entity<LoadedSource>` output retains the same entity identity across reads while its immutable
content version changes with the file bytes. A filesystem watcher invalidates the tracked external
file key, which makes the load invocation and its output entity potentially dirty; it does not push
file contents directly into compiler-owned artifact state.

The compiler core supplies typed entity references, query composition, content identity, and
incremental dependency tracking for this pattern. It does not define `Source`, `ModuleId`,
`ResolvedPath`, `ResolvedSource`, `LoadedSource`, filesystem lookup policy, virtual-file behavior,
or path normalization. A reusable filesystem integration belongs in an optional crate, not in the
language-neutral core. That crate supplies the ambient resolver-facing operation:

```rust
let bytes = pulsars_fs::read_file(path).await?;
```

`read_file` records the canonical external file key and observed generation against the current
resolver invocation before returning the authoritative bytes. The optional crate owns path
canonicalization, tracked-read race handling, watcher registration, and conservative recovery from
watcher overflow; it does not define the language's source artifact types.

Each compiler instance has one explicitly attached filesystem adapter, shared by its resolution
and mutation contexts. Resolvers run during the pull phase against a pinned read revision; they do
not run inside a mutation. Consequently, `read_file` adds its observation to the in-progress
resolution memo without publishing a revision or opening a public mutation. `FileMutationExt`
uses the same adapter when staging invalidation, ensuring that reads and invalidations derive the
same canonical external key. The adapter is attached through the compiler's typed service model.

`CompilerBuilder` records service definition types rather than requiring preconstructed runtime
service instances:

```rust
let compiler = Compiler::builder()
    .service::<Filesystem>(Some(filesystem_config))
    .service::<OtherService>(None)
    .build()
    .await?;
```

The builder's `build` operation first creates an internal compiler shell, then invokes each
registered service definition to construct the runtime service registry. A service has the
provisional construction contract:

```rust
trait Service: Send + Sync + Sized + 'static {
    const SERVICE_ID: ServiceId;

    type Config: Default;
    type State: PersistableValue;
    type Error: std::error::Error + Send + Sync + 'static;

    fn create(
        config: Self::Config,
        compiler: WeakCompiler,
    ) -> Result<(Self, Self::State), Self::Error>;
}
```

`CompilerBuilder::service::<S>(config: Option<S::Config>)` records `S` and remains directly
chainable. `None` selects `S::Config::default()`; `Some(config)` supplies the configuration
explicitly. Configurations are inert construction data rather than live service instances. The
compiler still constructs the runtime service during `build`, allowing a filesystem service to
select native, virtual, or test behavior without moving an already running service into the
builder. There is no separate service-registration configurator.

The returned `Self` is stored as `Arc<S>` in the immutable runtime registry, while the returned
`Self::State` is stored as `Arc<S::State>` in the initial compiler revision. A service without
owned revisioned data uses `State = ()`; a stateful service may use an immutable persistent
collection so revisions share unchanged structure. Runtime resources need not be persistable, but
revisioned state must encode deterministically so a durable revision tree can reconstruct every
semantic leaf.

`WeakCompiler` allows a service to retain access to its compiler without creating the strong
ownership cycle that would result if the compiler-owned service retained an `Arc<Compiler>`.
Invocation and mutation are unavailable until every service has been constructed and the service
registry has been sealed. The completed registry is immutable for the compiler's lifetime, because
replacing a service such as the filesystem could reinterpret the external identities recorded in
existing resolution memos. Changing that identity policy requires building a new compiler.

The registry's typed lookup may use Rust `TypeId` internally because service attachment is
process-local configuration rather than durable artifact, query, or implementation identity.
Each constructed service is stored as an `Arc<S>`, and typed lookup returns a cloned `Arc<S>`
rather than a borrow tied to the compiler. Resolver futures, mutation extensions, and
application-owned resources such as watchers may therefore retain a service across `.await`
without introducing registry lifetimes. The reverse link remains `WeakCompiler`, so the
compiler-owned service cannot create a strong ownership cycle.

`ServiceId` separately names the service's durable state and observation namespace. It is derived
from an explicit stable declaration, never `TypeId`, `type_name`, or builder order. Builder
validation rejects duplicate Rust service types and duplicate `ServiceId` declarations before
constructing any runtime service.

```rust
fn service<S: Service>(&self) -> Option<std::sync::Arc<S>>;
```

Service absence is a valid property of a compiler configuration, so generic typed lookup returns
`Option` rather than panicking or manufacturing a registry error. An operation which requires a
particular service, such as `read_file` or `FileMutationExt::invalidate_file`, translates `None`
into its own domain-specific error.

The constructed `Arc<S>` is immutable runtime logic and configuration, not independently mutable
resolver-visible state. A service which owns changing data also has an immutable state snapshot
associated with each compiler revision. Ambient service operations read the snapshot belonging to
the current read scope. Service-specific mutation extensions stage a new snapshot or delta together
with the external-key invalidations caused by that change; successful publication exposes both in
one revision, while callback or publication failure exposes neither. A read scope pinned to an
older revision continues observing its older service snapshot.

Services must not mutate resolver-visible owned data behind this revision mechanism. A real
filesystem is different: its bytes remain externally owned observations, so the filesystem service
uses tracked generation reads and invalidation rather than pretending to snapshot the operating
system. An editor-buffer service, by contrast, owns its buffer values and therefore stores them in
revisioned service state.

Resolver and application code do not receive a generic raw `S::State` accessor. Such an accessor
would either permit untracked reads or force every read to depend on the service's entire state.
Instead, each service exposes domain-specific ambient operations which read its pinned snapshot and
record the precise typed key observed:

```rust
let source = read_buffer(document_id).await?;
```

The service also exposes an explicitly imported mutation extension which stages state and
invalidation together:

```rust
use editor_service::EditorMutationExt;

compiler
    .mutate(|mutation| {
        mutation.set_buffer(document_id, new_text)?;
        Ok(())
    })
    .await?;
```

The compiler core provides lower-level typed state and dependency-key machinery to service
implementors, while ordinary compiler and language code use these service-specific operations.

Dependency keys are independent typed values rather than one associated key type per service:

```rust
trait DependencyKey:
    ValueIdentity + Clone + Send + Sync + 'static
{
}
```

A service may define several observation families, such as `BufferContentsKey(DocumentId)` and
`BufferMetadataKey(DocumentId)`. Their `ValueIdentity` implementations use distinct stable domains,
so durable dependency records cannot confuse observations which happen to wrap the same underlying
identifier. Key encoding is required only when the value itself must be reconstructed; invalidation
and memo validation can operate on the stable `ValueId`. This provides fine-grained invalidation
without forcing a service to maintain one central key enum.

Service authors access revisioned state through a scoped, dependency-recording primitive:

```rust
fn observe<S, K, F, R>(
    key: K,
    callback: F,
) -> Result<R, ServiceAccessError>
where
    S: Service,
    K: DependencyKey,
    F: FnOnce(&S, &S::State) -> R;
```

`observe` requires an ambient read or resolver scope, retrieves the runtime service and its pinned
revision state, records the current generation of `key`, and borrows runtime and state only for the
callback. Its callback output is transparent; a service-specific operation may return its own
`Result` and map missing-service or missing-context access failures into its domain error. Borrowed
state cannot escape the callback.

Services which expose revisioned state changes implement a separate capability:

```rust
trait MutableService: Service {
    type Update<'a>
    where
        Self: 'a;

    fn update<'a>(
        &'a self,
        state: &'a mut Self::State,
        observations: Observations<'a, Self>,
    ) -> Self::Update<'a>;
}
```

The service-defined facade owns the public mutation vocabulary:

```rust
struct EditorBuffersUpdate<'a> {
    state: &'a mut EditorBuffersState,
    observations: Observations<'a, EditorBuffers>,
}

impl EditorBuffersUpdate<'_> {
    fn set_buffer(&mut self, document_id: DocumentId, text: Arc<str>) {
        self.state.insert(document_id, text);
        self.observations
            .invalidate(BufferContentsKey(document_id));
    }
}

mutation.update::<EditorBuffers, _, _, _>(|buffers| {
    buffers.set_buffer(document_id, new_text);
    Ok(())
})?;
```

`update` clones the service's already staged state, or its base-revision state on first access, into
a private candidate, then asks the runtime service to construct its GAT facade over that state and a
scoped `Observations<S>` capability. The generic API never exposes raw mutable service state.
Successful return compares the old and new state `ValueId`, then stages the candidate and its
observation changes together. Callback failure discards both while preserving state staged before
this update call. A later update of the same service begins from the successfully staged state. A
semantic state change with neither keyed invalidation nor namespace reset is rejected as a service
implementation bug. Services with no state-changing API implement only `Service`, avoiding a
meaningless update type.

Invalidation without an owned state change uses the same staged dependency-key mechanism:

```rust
fn invalidate<S: Service, K: DependencyKey>(
    &mut self,
    key: K,
);
```

`Mutation::invalidate::<S, K>` is infallible and has no immediate effect. `S::SERVICE_ID`
names the durable observation namespace. Repeated invalidation of the same service and key within
one mutation is deduplicated. Successful publication assigns that key the new revision generation,
making memos which observed an earlier generation dirty; callback or publication failure leaves
its prior generation unchanged. Invalidating a key with no current in-memory dependents remains
meaningful because a durable memo may still contain the earlier observation. Service-specific
extensions perform fallible domain work such as path canonicalization before calling this
primitive. `Observations<S>::invalidate` records the scoped equivalent inside a service facade.

Loss of observation continuity uses a service-wide reset:

```rust
mutation.reset_observations::<Filesystem>();
```

`Observations<S>::reset` provides the same operation to service-defined update methods. One reset
installs a fresh observation epoch and clears that service's key-generation map. It subsumes all
keyed invalidations for the same service in that mutation regardless of call order, so repeated
resets and mixed keyed invalidations have one canonical revision representation.

Dependency generations are opaque values with the semantic components:

```text
DependencyGeneration {
    external-observation epoch,
    compiler revision,
}
```

A fresh compiler run uses a new epoch by default, because mutable external state may have changed
while no watcher was active. A durable memo which directly observed an earlier service or
filesystem generation therefore fails validation and reruns its leaf resolver. If that resolver
reproduces the same artifact `ContentId`, persisted downstream memos remain green and can still be
reused. A service may preserve an epoch only when it can prove observation continuity. Watcher
overflow or any other loss of continuity conservatively rotates the affected observation domain's
epoch.

Service construction is initially order-independent. A service constructor cannot inspect another
service or invoke queries and mutations while `build` is assembling the registry; it may only
retain its `WeakCompiler` for use after construction completes. Registration order therefore has no
semantic effect, and accidental service cycles cannot arise through partial-registry lookup. If a
real service later requires construction-time dependencies, those dependencies must be declared
explicitly as types so the builder can validate their presence, topologically order construction,
and reject cycles. The initial API does not provide that mechanism speculatively.

Service construction is fail-fast. When one `Service::create` call fails, `build` stops, drops
services already constructed for that incomplete compiler, and returns a compiler build error
which erases the concrete service error while preserving it as a downcastable source. The service's
Rust type name may be included as diagnostic context because it is not used as persisted identity.
The builder does not continue creating services merely to aggregate additional failures after the
compiler is already known to be unusable.

The general verb is deliberately `invoke`, rather than `query`, so call sites do not repeat
`query::<Query<...>>` and the ambient mechanism is not needlessly named after its first descriptor
family. `Query<I, O>` is the only accepted invocable descriptor initially. Supporting another
invocable kind requires its own contract rather than being inferred from the general name.

The grammar builder's ambient scope is synchronous, but a read callback or resolver future may
suspend and resume on another thread. The compiler must therefore install the resolution context
around each poll of either future, not hold an ordinary scoped thread-local context across
`.await`. An `invoke` captures a scoped child handle before returning its future; that handle can
access the parent context only while the structured read scope remains open:

```text
poll resolver future
    -> install ambient resolution context
    -> resolver calls invoke::<Query<...>>(...)
    -> child invocation captures a scoped context handle
    -> remove ambient context before poll returns
```

This mechanism remains executor-neutral and does not require a Tokio task-local. Arbitrarily
spawned tasks do not implicitly inherit the context. An invocation future created within the scope
may be explicitly moved to another task and joined before the scope closes; broader context
propagation and concurrent scheduling remain deferred.

How the compiler stores heterogeneous registered resolvers after extracting their static input
and output shapes remains an implementation decision; `Resolver` itself need not prematurely
adopt an object-safe interface.

Cardinality is part of `I`, rather than an implicit property of a query population:

- `Input<T>` supplies exactly one resolved `T` leaf to each resolution;
- `Input<Option<T>>` supplies zero or one resolved `T` leaf;
- `Input<Many<T>>` supplies the explicitly passed ordered collection of resolved `T` leaves;
- `Input<Set<T>>` supplies the explicitly passed canonical set of resolved `T` leaves; and
- tuples compose selectors, so `Input<(A, B)>` supplies one related `A` and `B` row while wrappers
  can be applied to individual tuple elements.

The default produced output cardinality is also singular. `Output<T>` contains exactly one produced
`T` leaf, and `Output<(T, U)>` contains exactly one paired output row. `Output<Many<T>>` contains an
ordered collection of zero or more produced `T` leaves, while `Output<Set<T>>` contains a canonical
set. Successful materialization maps those shapes to their resolved leaves. The same resolved
collection representation works in both directions, so one invocation's result can directly
become a compatible child query's input.

Unlike a Bevy system query over one uniform world population, a collection input does not select
matching entities visible to the engine. The parent resolver or root caller constructs the
specific `Many<T>` or `Set<T>` and passes it to `invoke`. Member entity identities form the
aggregate invocation key; member content becomes a memo dependency only when the resolver loads or
otherwise observes that entity in its pinned read revision.

For example, two source entities induce two independent parse resolutions because `Input<Source>`
is singular:

```text
parse(Source S1) -> (Ast A1, Diagnostics D1)
parse(Source S2) -> (Ast A2, Diagnostics D2)
```

Linking instead has one resolution over the object-code set passed by its caller:

```text
link(Set<ObjectCode> { O1, O2, O3 }) -> Executable E1
```

The membership of a `Set<T>` argument is part of that aggregate query instance's identity. Adding,
removing, or replacing an entity handle therefore selects a different instance; the memo for the
old immutable set may remain cached. Re-resolving a retained member preserves the invocation
identity and changes only the observed content dependencies of resolvers which load it. The
artifact kinds and resolver edges remain static while the number of runtime resolutions and set
members is revision-dependent.

The registered query shapes provide the static typed edges from which resolver bodies compose the
compiler graph through `invoke`:

```text
Source -> Ast -> Hir -> ObjectCode -> Executable
```

Every nested query call remains one of those registered direct edges. The runtime artifact graph is
formed by the concrete query instances actually issued. Data such as imports can determine how
many child queries are issued, splitting the pipeline by introducing more source instances, while
stable entity identity can merge branches when several import paths reach the same module:

```text
Source(main) -> Ast(main) -> Hir(main) -> Object(main)
                               +-> Source(foo) -> Ast(foo) -> Hir(foo) -> Object(foo)
                               `-> Source(bar) -> Ast(bar) -> Hir(bar) -> Object(bar)

Object(main) --+
Object(foo)  --+-> link -> Executable
Object(bar)  --+
```

Distinct entity branches may additionally resolve to the same `ContentId`, sharing one immutable
value allocation without collapsing their logical graph identities.

The available resolver-edge shapes are static even though resolver bodies choose which instances
of those edges to invoke and the runtime number and sharing pattern vary with the root query inputs.
Input construction, traversal, tuple-relation, nested-query, and output-cardinality operations
must preserve those explicit relationships; their exact API beyond the cardinality rules above
remains to be designed.

Execution is demand-driven. Evaluating a `Query<I, O>` over its supplied input validates the
relevant prior resolution memo. Each entity dependency compares the content currently resolved for
its stable `EntityId` with the `ContentId` observed by that memo. The engine recursively resolves
only dirty entities actually reached by the pull and runs the current resolver only when an
observed dependency content ID or implementation identity no longer validates. An output artifact
type alone does not select a resolver: every root or nested query call identifies the complete
input and output shape. A revision change does not eagerly run every resolver over every matching
entity. Independent requested resolutions may later be batched, scheduled, or executed in
parallel, but scheduling is an optimization over the same pull semantics and is not part of the
correctness contract.

External integrations invalidate stable observations rather than immutable content. A filesystem
adapter maps a watched canonical path to a stable external file key. Each tracked read records that
key and its observed generation against the language-owned load invocation; after output
materialization, the reverse dependency is effectively
`FileKey -> InvocationId -> Entity<LoadedSource>`. A watcher event publishes a revision in which
the file key is dirty, making the loader output and its reverse dependents potentially dirty, but
performs no eager file read or compiler work. The next pull reruns the loader:

```text
file key F -> loader invocation I -> LoadedSource entity L
    old revision: L -> content C1
    watcher:      invalidate F
    next pull:    rerun I and resolve L -> content C2
```

If `C2 == C1`, `L` becomes green and its dependents retain their prior results. If the content
changed, only dependents which observed `L @ C1` rerun. Watcher notifications are invalidation
hints rather than file contents: the loader read remains authoritative, and a filesystem adapter
must conservatively invalidate affected entities after watcher overflow or lost continuity. The
same language-neutral invalidation facility can support remote resources, environment
observations, and editor integrations.

File invalidation exists only on the mutation handle:

```rust
use pulsars_fs::FileMutationExt;

compiler
    .mutate(|mutation| {
        for path in changed_paths {
            mutation.invalidate_file(path)?;
        }
        Ok(())
    })
    .await?;
```

The optional filesystem crate supplies `invalidate_file` through the explicitly imported
`FileMutationExt` trait. It translates the supplied path through the same canonicalization policy
as `read_file` and invalidates the associated external key in the staged revision. The core
mutation type retains only a generic external-key invalidation mechanism. Successful return from
`mutate` atomically publishes one revision for all of the callback's invalidations, so a separate
`invalidate_files` operation is unnecessary. An automatic watcher batches its changed paths into
this same mutation flow; there is no compiler-level `invalidate_file` convenience and no
watcher-only invalidation path. The extension trait is imported directly rather than through a
prelude.

An automatic watcher is an application-owned RAII resource created by the optional filesystem
crate. It owns its background execution and operating-system resources, retains only the
shared filesystem adapter and the capability needed to submit compiler mutations, and batches each
event burst into the mutation flow above. The application keeps the watcher handle alive for as
long as watching is required; dropping the handle stops watching and releases those resources.
`Compiler` neither owns nor implicitly starts a watcher, so compiler use without filesystem
watching has no watcher lifecycle or runtime requirements.

Only successful outputs create reusable resolution memos. Concurrent requests for the same
in-flight query instance may share its eventual result; the `Arc`-backed `ResolveError` lets every
waiter observe the same failure without requiring a concrete resolver error to implement `Clone`.
After a failed invocation completes, the engine removes that in-flight entry rather than retaining
the failure as a memo. A later invocation therefore retries transient resolver, storage, and
environment failures. Language diagnostics are successful outputs and are unaffected by this rule.

Completed resolution memos are derived cache state rather than authoritative compiler state. A
memo may be evicted whenever no in-flight or pinned evaluation is using it; a later pull remains
correct by rerunning the resolver. Eviction does not remove stable entity identities, live
revision bindings, immutable artifact content required by live revisions, or external invalidation
generations.

When a durable backend contains a memo for the exact `InvocationId` and `ImplementationId`, a pull
may reload it instead of rerunning the resolver. The engine validates the memo's input identity,
observed entity/content dependencies, nested scalar-invocation dependencies, external dependency
generations, and output identities against the pinned revision. If those observations remain
green and the output content is available, the engine hydrates and reuses the outputs. A missing
memo or missing cached output is a cache miss and permits re-resolution; malformed or
identity-inconsistent durable data is corruption. Cross-process reuse is available only when every
required output and dependency representation is persistable. An evicted non-persistable scalar
result must be produced again.

Completed in-memory memos are retained in a configurable weighted LRU. Active operations own
cloned memo values independently, so removing the cache's indexed reference never invalidates
in-progress validation or a returned result. Their allocations may consequently outlive eviction;
the budget bounds idle cache ownership rather than all live work. Memo weight is derived from the
memo's own structure, including its dependency and output records, rather than from the separately
owned artifact content to which those records refer. The compiler builder may override the
in-memory budget, while durable memo storage remains independent of it. The initial numeric default
is an implementation and benchmarking choice rather than a semantic constant.

A parent resolution records each returned artifact entity together with the `ContentId` it
observed, not the child resolution memo object. The stable entity record knows its producer. If the
child entity is invalidated and its producer reruns to the same content, output cutoff therefore
leaves the parent resolution valid. Inline scalar child outputs have no entity record, so their
dependency retains the child `InvocationId` and observed scalar `ValueId` instead.

Resolver registration uses the inferred async-function adapter above. `Input` has the foundational
`get` and `into_inner` accessors; specialized conveniences and the detailed `Many` and `Set`
collection APIs remain open. The rejected opaque-return descriptor design is not an identity
mechanism: distinct opaque return positions which hide the same concrete descriptor do not produce
distinct runtime `TypeId` values. Resolver routing is keyed by `Query<I, O>`, not by that opaque
return type or the output artifact type alone. Persisted routing uses the shape-derived `QueryId`,
not either opaque or concrete Rust type identity.

A write phase has the shape `compiler.mutate(|mutation| -> Result<_, _> { ... })`. The callback
stages service-defined external-state changes and invalidates their tracked keys. An editor service,
for example, may stage new buffer contents and invalidate the corresponding document key in one
mutation; a later resolver pull reads that service and produces the new immutable source artifact.
Build requests and other per-invocation values are passed directly as root query inputs rather than
published into compiler state. The initial core has no operation for binding arbitrary artifact
content without a producer. Successful return atomically publishes one new revision, and error
leaves the prior revision visible. There is no separate public publish or commit operation. The
engine retains prior resolution memos and validates their recorded dependencies; it does not
rebuild every artifact for each revision.

Artifact production and retrieval are asynchronous from the initial API so resolvers can query
durable entities without eager hydration or internal blocking. Resolutions are async,
while generated parsing, lowering, and other CPU-bound phases remain ordinary synchronous calls
made inside resolver bodies. This supports storage I/O and does not imply parallel scheduling.

`Compiler::mutate(...)` itself is awaited because publishing a successful revision may write
durable state, but its user callback is synchronous and returns `Result`. A staged write
transaction therefore cannot be retained across an arbitrary user-controlled await. The callback's
successful return is the single publish boundary; failure discards the staged delta.

```rust
enum MutateError<E> {
    Callback(E),
    Publish(PublishError),
}

async fn mutate<F, R, E>(
    &self,
    callback: F,
) -> Result<R, MutateError<E>>
where
    F: FnOnce(&mut Mutation<'_>) -> Result<R, E>;
```

The callback's concrete error remains statically typed because mutation has no heterogeneous
resolver-dispatch boundary. `mutate` returns the callback's successful value only after
publication succeeds. `MutateError::Callback` leaves the staged delta unpublished, while
`MutateError::Publish` leaves the prior revision current. An infallible callback uses
`Infallible`.

Mutation transactions are serialized per compiler. A call acquires the writer permit before
selecting its base, so its synchronous callback always stages changes against the latest published
revision. The permit remains held through any asynchronous durable publication; another mutation
waits, while read scopes continue against their independently pinned revisions. Callback failure
discards the staged delta, and the compiler never replays a user callback automatically. This
prevents lost updates without introducing callback retry or revision-merge semantics.

Each compiler chooses one structured diagnostic type `D`; the compiler core does not define a
message-and-span diagnostic model. A resolver may return a recovered semantic artifact and one or
more diagnostic entities. Engine or resolver failures which prevent producing the required
outputs, including cycles and corrupt storage, remain structurally distinct from language
diagnostics.

A diagnostic entity has its own identity and optional persistence. A resolver which queries only an
AST entity does not implicitly depend on the parse-diagnostics entity produced beside it. A
diagnostics-only change can therefore update reporting without invalidating semantic dependents.
Rendering, wording, and resolution against current source locations remain outside the core.

A resolver's typed artifact inputs record the actual entity-level DAG edges automatically. A
generated parser is called by an ordinary language-owned parse resolver which queries a source
entity. A generated lowerer is called by an ordinary lowering resolver which queries the AST
entity; that artifact read is the incremental lowering-to-AST edge. Type checking and later
language-specific resolvers can be layered above the same mechanism without becoming
Pulsars-owned definitions.

The CST, AST, and HIR layers define progressively more abstract typed artifacts rather than asking
each resolver to configure an arbitrary equivalence policy:

- the lossless CST result has exact identity, including trivia;
- the generated AST is a typed structural view over that CST, with identity derived through its
  non-trivial structure; and
- generated HIR values provide their existing schema-scoped content identity.

A trivia-only edit re-resolves the stable source and CST entities to new exact content and reruns
parsing. The parser's AST output entity keeps its identity; if the typed AST has the same
non-trivial `ContentId`, the lowering resolver's observed `(AST EntityId, ContentId)` dependency
remains green and lowering does not rerun. Resolvers that need current exact text or locations query
the source, CST, or source-location entity rather than treating the AST as lossless identity.

`Syntax::non_trivial()` is the allocation-free mechanism supporting AST identity over the existing
green allocation; it is not a resolver-level declaration that trivia is semantically irrelevant.
The compiler core consumes identity defined by the typed artifact. Whether a derived AST entity is
persisted directly or reconstructed from its exact CST dependency remains a storage-contract
decision.

Generated AST values share their editor through the Pulsars-owned `SharedEditor`, backed by
`Arc<RwLock<SyntaxEditor>>`. They are therefore `Send + Sync` artifact values rather than imposing
a single-threaded boundary on the compiler layer. Generated operations use `borrow()` for reads
and `borrow_mut()` only when minting handles or editing, without exposing the lock implementation
in every generated language.

Semantic artifacts, provenance, source locations, and rendered diagnostics must be independently
addressable. In particular, a trivia-only edit may leave canonical syntax and semantic HIR
unchanged while updating the source-location map. Semantic dependents can then remain cached, and
diagnostic presentation can resolve existing origin references against current spans. A cache
entry that stores only semantic HIR must not claim to preserve source locations.

Pulsars provides built-in `miette` integration in the separate optional
`pulsars-presentation-miette` crate, not as a compiler-core dependency or feature. The adapter
combines generated structured lowering diagnostics, their generated `Vocabulary`, current
`SourceLocations`, and current source text to produce owned `miette::Diagnostic` values with
resolved labels and presentation metadata. Cached diagnostics continue to contain stable anchors,
not `miette::SourceSpan` values. Parser diagnostic presentation remains a later language-facing
layer.

Grammar-named roles compile to zero-width parser actions. Replay retains their boundaries as
significant-token coordinates in a `SyntaxTree`/`SyntaxEditor` sidecar, outside green-node content
identity. Generated location traversal turns those boundaries into `SyntaxInsertion` entries, so a
missing role can point between tokens and trivia-only changes recompute the current byte offset.
Bare green syntax and structurally edited trees without a trustworthy sidecar simply omit the
insertion label rather than guessing.

The lowering builder also resolves presentation articles at build time. `Article::Auto` normalizes
hyphens and underscores before selecting `a` or `an`; explicit `A`, `An`, and `None` policies can
override it on targets and typed captures. Generated vocabulary contains the resolved display
metadata, but article policy is excluded from semantic HIR schema identity.

The adapter neither logs nor renders automatically and does not enable `miette`'s `fancy` feature.
The top-level application selects graphical, narratable, JSON, or custom report handling. Keeping
the integration outside core also permits later Ariadne, `annotate-snippets`, IDE-protocol, or
machine-readable adapters over the same structured artifacts.

Concurrency, scheduling, SCC evaluation, remote execution, and distributed cache publication are
later design problems. The first core should have deterministic single-process semantics and an
API that does not preclude concurrency.

Gitana is an optional persistence adapter, not a core dependency or the definition of cache
semantics. It was retained only after the storage contract was independently accepted and tested
with the in-memory implementation. The adapter lives in `pulsars-compiler-gitana`; no Gitana type,
version, object identity, or ref name enters `pulsars-compiler`.

## Provisional ownership boundaries

Crate names are intentionally provisional; ownership matters more than the names at this stage.

| Owner | Responsibility |
|---|---|
| `pulsars-syntax` | CST runtime, neutral symbolic-role protocol, syntax role/anchor identities, and immutable source-location snapshots |
| `pulsars-syntax-builder` | grammar compilation plus generation of runtime AST, symbolic role traits, canonical syntax-role identities, schema fingerprint, and location traversal |
| lowering builder crate | `LoweringPlan`, `Hir`, `Lowering`, combinators, validation, inspection, and code generation |
| HIR runtime crate | conventional generated HIR support, content identity, HIR paths, origins, lowered values, and structured lowering diagnostics; depends on the syntax runtime but contains no tree or interner |
| compiler/artifact crate | stable typed entities, immutable revisioned artifact content, incremental resolution, scoped reads, service-backed mutations, and storage abstraction, independent of HIR |
| optional external-integration crates | ambient tracked reads and compiler extension methods for services such as filesystems, including watcher-driven invalidation, without defining language source types |
| optional persistence crates | Gitana or other durable implementations of the accepted storage abstraction |
| optional presentation crates | adapters such as `miette`, resolving current spans without changing cached diagnostic artifacts |
| generated syntax crate | parser, AST types, and symbolic role traits generated from the grammar |
| generated HIR crate | HIR kinds/types, lowering functions, action trait, and language-specific action implementation |

The lowering builder is expected to be a build dependency. Generated runtime code should depend
only on small runtime crates, never on the builder.

## Implementation sequence and review gates

Each gate is a discussion point. Completing one stage does not authorize silently choosing the
open design of the next.

### Stage 0: establish the baseline

Tasks:

- freeze this document as the current proposal;
- inventory every uncommitted prototype component against it;
- classify each component as reusable mechanism, rewrite, independent follow-up, or discard;
- identify prototype-generated documentation and README claims that are not accepted contracts;
  and
- preserve focused tests whose behavior remains required, while rewriting tests coupled to the
  rejected runtime plan interpreter or generic IR model.

Exit criteria:

- a component-by-component disposition is reviewed;
- no prototype API is treated as accepted merely because consumers compile; and
- the working tree has a clear boundary between baseline work and the new implementation.

### Stage 1: lowering handles, context, and plan

Implement only the build-time foundation:

- `LoweringPlan::build` and the returned first-class `Hir`;
- a non-generic `Lowering` handle;
- a grammar-style ambient build context;
- memoization by target name with tie-the-knot recursion;
- product and category definitions;
- `named` target fields and cardinality inference;
- root-driven graph collection;
- deterministic plan ordering;
- duplicate, unbound, and incompatible-definition diagnostics; and
- an inspectable debug/graph representation.

Use a private test fixture implementing the same typed symbolic-source protocol that generated
syntax will use in Stage 2. Do not expose a temporary stringly source API, public plan struct
literals, or a runtime evaluator merely to make this stage independently testable.

Review gate:

- approve the exact authoring shape using one recursive product and one category example;
- confirm that the plan is understandable without reading generated code; and
- confirm that one target has exactly one definition.

### Stage 2: generated typed source roles

Generate stable role identity types and extension traits over the neutral `RoleSource<Role>`
protocol. Implement runtime projections with the existing resilient result shapes, and use the
symbolic implementation supplied by the lowering builder.

Test:

- `One`, `Optional`, and `Many` node roles;
- token roles and grammar categories;
- use of the same fluent names on runtime AST values and symbolic sources;
- compile failures for nonexistent roles and invalid cardinality operations; and
- no dependency from generated syntax on the lowering builder crate.

Review gate:

- write representative lowering definitions for two tiny grammars;
- inspect the compiler errors from incorrect definitions; and
- approve the boundary between `pulsars-syntax` and the lowering builder.

### Stage 3: decide HIR storage

**Complete.** The comparison in `spikes/hir-storage/README.md` selected conventional generated
immutable structs and enums. Incremental queries own reuse; HIR construction performs no general
structural interning. Content identity remains allocation-independent and provenance remains an
occurrence sidecar.

### Stage 4a: generate semantic HIR data types

**Complete.** Generate:

- canonical schema-scoped target and field enums;
- a whole-plan schema fingerprint;
- typed product structs and category enums;
- an `Arc`-backed boundary for every category in a recursive family;
- private singular, optional, and repeated fields with borrowed accessors;
- contextual type-state product builders;
- explicit category member constructors;
- nominal syntax-backed leaf targets retaining generated AST subtrees; and
- canonical semantic encoding and allocation-independent content IDs.

This slice deliberately generates values only. It contains no runtime lowering functions,
provenance construction, diagnostics, actions, query wrappers, plan interpreter, or dynamic
target lookup.

Evidence:

- the checked-in JSON fixture compiles the generated source as ordinary Rust;
- runtime tests cover construction, borrowed access, recursive projection, collection defaults,
  and content identity;
- compile tests reject missing required fields and duplicate field assignment;
- generator tests cover single- and multiple-category recursive roots and reject product-only
  recursive families; and
- generation and the schema fingerprint are stable when reachable helpers are called before the
  root.

### Stage 4b: generate direct recursive lowerers

Implement this stage in four independently reviewed slices.

#### Stage 4b.1: syntax anchors and current locations

**Implemented in the current working tree.**

- add syntax-schema fingerprints, canonical role IDs, role-relative anchors, and immutable
  `SourceLocations<SourceId>` to the syntax runtime;
- generate canonical syntax-role enums and exact Rust identifier metadata;
- generate role-aware location traversal beside each AST; and
- prove that trivia changes preserve anchors while a rebuilt location snapshot reports current
  ranges.

Evidence:

- runtime tests cover immutable shared anchor paths, sorted location lookup, and schema mismatch;
- generator tests cover canonical owner-plus-role numbering, exact Rust metadata, and schema
  stability when unreachable helpers are constructed first;
- JSON tests cover singular, repeated, token, category-transparent, absent, trivia-shifted, and
  post-edit locations while proving old snapshots remain unchanged; and
- arithmetic tests cover recursive category paths and kind-agnostic operator-token roles.

#### Stage 4b.2: HIR provenance runtime

**Implemented in the current branch.**

- add erased HIR target and field IDs plus `HirStep`;
- add direct, composite, and synthetic `Origin`;
- implement immutable `Origins` branch construction, schema validation, sharing, and sparse
  lookup;
- add the deliberately small `Lowered<T>` API; and
- add immutable structured diagnostics sufficient to retain recovered failures.

Evidence:

- generated target and field enums erase explicitly to schema-scoped runtime IDs;
- runtime tests cover canonical and deduplicated origins, sorted branch construction, duplicate
  rejection, both schema mismatch cases, physical child-root sharing, and total nearest-ancestor
  lookup;
- `Lowered<T>` exposes only the agreed value/origin access and consuming operations;
- diagnostics retain schema identities, target, HIR path, syntax anchor, and structured failure
  kind without rendering or eager spans; and
- the JSON fixture follows a generated HIR path to a generated syntax anchor and resolves its
  current source range.

#### Stage 4b.3: outcome policies and totality

**Implemented in the current branch.**

- add the `unit()` target body;
- add target-level `propagate_failure()`;
- add category `otherwise`, `recover_with`, `propagate_no_match`, and
  `propagate_failure`;
- represent normal members separately from fallback and recovery targets in the resolved plan;
- validate policy-target input compatibility and generated category membership; and
- compute recursive `NoMatch`/`Failed` escape summaries to prove or reject root totality.

Evidence:

- generated zero-field products are public unit structs with `new()` and semantic content
  identity;
- resolved categories retain ordinary authored member order separately from fallback and recovery
  targets, while generated category variants include each distinct policy target;
- plan tests cover missing and duplicate declarations, incompatible policy input, explicit
  propagation, total same-input members, non-total roots, and non-terminating policy cycles;
- recursive fixed-point summaries promote dependent `NoMatch` to product failure and account for
  required, optional, and repeated construction; and
- the JSON fixture uses distinct ordinary, fallback, and recovery paths while preserving
  conventional generated HIR values.

#### Stage 4b.4: direct generated execution

**Implemented in the current branch.**

- generate one private, query-neutral Rust function per target;
- emit direct role projection, cardinality handling, product construction, and provenance joins;
- dispatch initial category members by generated AST type/cast, with explicit commitment;
- emit private `LoweringAttempt<T>` and structural failure propagation;
- record recovered failures as diagnostics and invoke explicit policy targets directly; and
- emit the public total root returning `(Lowered<HirRoot>, Diagnostics)`.

Generated code resolves AST names through the `syntax` alias supplied by its `include!` context.
Incremental wrappers belong to Stage 6.

Evidence:

- resolved targets and role selections retain exact generated Rust identifiers as code-generation
  metadata without adding them to semantic schema identity;
- generated targets call one another directly and project roles through generated `RoleSource`
  implementations, with no interpreter, dynamic registry, or runtime target lookup;
- total, no-match-only, failure-only, and combined target results receive distinct private return
  shapes, so the public total root needs no panic arm or implicit fallback;
- generated product construction prefixes dependent failures and joins shared provenance
  subtrees under generated field paths;
- generated category execution distinguishes cast miss, committed failure, fallback, and recovery,
  and records only recovered failures in the diagnostics artifact; and
- the checked-in JSON fixture compiles the emitted lowerer and tests clean recursive lowering,
  direct origins, synthetic fallback without a diagnostic, malformed-input recovery, prefixed
  failure paths, structured diagnostics, and synthetic recovered origins.

Review gate:

- review and test each slice before beginning the next;
- inspect generated Rust rather than only snapshots;
- verify that runtime code contains no plan interpreter or dynamic target lookup; and
- verify clean and malformed recursive fixtures, direct/composite/synthetic origin resolution,
  trivia-only location changes, committed failure, fallback, recovery, and totality rejection.

### Stage 5: structural matching, actions, and rich diagnostics

Add, in that order:

1. structural role-sequence patterns and typed captures; **implemented as Stage 5.1**
2. ordered category matching with `NoMatch`, `Matched`, and committed `Failed`; **implemented as
   Stage 5.1**
3. typed source-backed targets and removal of token-to-scalar construction; **implemented as
   Stage 5.2**
4. generated named-action traits, only after a concrete structural case requires them;
5. generated structural lowering vocabulary and optional miette presentation; **implemented as
   Stage 5.3** (language-authored diagnostic declarations remain deferred);
6. explicit provenance overrides for actions and HIR transformations; and
7. any recovery combinators motivated by real structural-matching cases beyond the Stage 4b
   category policies.

Test malformed reserved forms specifically: once recognized, they must recover as that form and
must not fall through to a broader category member.

Review gate:

- approve the final public lowering vocabulary;
- verify that common rules need no custom Rust action;
- if actions become necessary, verify that dispatch is a direct generated call; and
- verify total lowering of malformed test inputs.

#### Excess adoption prerequisites

The first concrete Excess migration plan demonstrated two missing framework boundaries:
exact-spelling dispatch on a singular generated token role such as a Pratt node's
`operator: AnyToken`, and build-time rejection of unsupported members inside grammar
`category(...)` before generated typed categories silently omit them.

Both generic prerequisites are now implemented. Their design, semantics, and verification are
recorded in
[`singular-token-recognition-and-category-validation.md`](singular-token-recognition-and-category-validation.md).
They do not authorize named actions, token-to-scalar construction, a runtime pattern interpreter,
or any Excess-specific target or operator names.

### Stage 6: incremental resolver core

Review the current query prototype against the required contract, then implement or retain the
smallest language-independent core.

#### Stage 6.1: static compiler shell

Implement only the type and construction boundary:

- stable identity and artifact traits;
- `InputValue`, `OutputValue`, and `Query<I, O>`;
- ordinary async-function adaptation to `Resolver<Query<I, O>>`;
- `Service`, its configuration and initial revision state;
- `CompilerBuilder` service and resolver registration;
- duplicate registration and fail-fast service-construction diagnostics; and
- immutable service and resolver registries in the completed `Compiler`.

This slice contains no query execution, revision publication, mutation, persistence, resolution
memo, or content cache. Rust `TypeId` may be used only for process-local registry routing; all
durable identities in the shell follow the explicit schema and shape contracts above.

Review gate:

- compile representative scalar, artifact, tuple, `Option`, `Many`, and `Set` shapes;
- infer query shapes and resolver errors from ordinary async functions;
- construct default and explicitly configured services with initial state;
- reject duplicate service types and duplicate exact query shapes;
- fail service construction without exposing a partial compiler;
- prove completed compiler registries cannot be mutated; and
- inspect every persisted-capable identity for accidental `TypeId` or `type_name` input.

Test:

- typed service and resolver registration, duplicate rejection, service construction failure, and
  immutable post-build registries;
- separation of stable `EntityId` from immutable `ContentId`.

#### Stage 6.2: non-incremental read and invocation kernel

Implement the smallest executable query graph before introducing revisions:

- `InvocationId` derived from the exact `QueryId` and complete resolved input identity;
- type-erased dispatch which preserves concrete resolver errors through `ResolveError`;
- `Compiler::read`, root `Compiler::invoke`, and ambient `invoke` and `load`;
- an ambient context installed around each future poll rather than held in a thread local across
  suspension;
- structured read-scope closure which prevents an escaped invocation from retaining compiler
  scope state;
- recursive output materialization for fixed, optional, tuple, `Many`, and `Set` paths;
- deterministic artifact `EntityId` assignment from invocation identity and structural output
  path;
- atomic publication of a complete output shape into an authoritative in-memory artifact store;
  and
- allocation sharing for equal `(SchemaId, ContentId)` values across distinct entity identities.

`OutputValue::materialize` is a hidden derive-facing hook. Framework scalar and composite
implementations supply it directly; generated and handwritten artifact implementations delegate
their leaf to `OutputMaterializer::artifact`. Resolver authors continue to construct only
`Output<O>`.

This slice deliberately reruns every invocation. It contains no dependency recording, resolution
memo, output cutoff, revision publication, invalidation, mutation, persistence adapter, hydration
cache, or concurrent scheduling policy. Repeated resolution of the same invocation reuses its
deterministic entity identities, while the in-memory store supplies only the current authoritative
binding until revision snapshots are introduced.

Review gate:

- invoke an ordinary registered async function through its exact input/output shape;
- compose nested queries through the ambient free function;
- load typed immutable artifact values explicitly;
- preserve downcasting of resolver failures and structured engine failures;
- verify fixed, optional, positional-`Many`, and value-keyed-`Set` entity paths;
- share equal content without conflating distinct entity identities;
- reject missing resolvers, unknown entities, cycles, ambient calls outside a read scope, and work
  which escapes a closed read scope;
- suspend a resolver on one thread and resume it on another while retaining nested ambient
  invocation; and
- verify that the compiler crate remains language-neutral.

#### Stage 6.3: completed in-memory resolution memos

Add the first reusable DAG layer while the compiler still has one immutable, non-revisioned state:

- retain one completed in-memory memo by exact `InvocationId`;
- store the exact `QueryId`, registered `ResolverImplementation`, resolved output identity,
  type-erased cloneable output value, produced artifact observations, and canonical direct
  dependencies;
- record every observed artifact dependency as `(SchemaId, EntityId, ContentId)`;
- record a nested invocation's resolved `ValueId` so inline scalar values and composite
  cardinality remain observable without making its memo an artifact dependency;
- retain the producer `InvocationId` on each authoritative entity binding for later recursive
  validation;
- deduplicate direct dependencies independently of observation order;
- reuse a completed memo without rerunning its resolver; and
- publish a memo only after its resolver output has materialized and its complete artifact shape
  has committed successfully.

This slice captures the information later validation needs but does not validate it yet. The
compiler registries and authoritative artifact state are immutable for the lifetime of this
single-revision shell, so an exact completed memo is immediately reusable. Resolver failures and
engine failures do not create memos, and a later call retries them.

Concurrent misses for the same invocation are not coalesced in this slice. Runtime-neutral
in-flight sharing needs explicit waiter wake-up, owner cancellation, and failure-removal semantics,
so it remains part of the later scheduling work rather than being implicit in the completed-memo
store. Revision snapshots, invalidation, recursive validation, output cutoff, persistence, and
memo eviction also remain deferred.

Review gate:

- prove that an exact successful invocation runs once while a different input identity runs
  independently;
- prove that nested parent and child invocations are both reused;
- inspect canonical parent dependencies containing the nested result identity and exact artifact
  content observation;
- prove that duplicate observations of one artifact are stored once;
- prove that failed invocations retry and leave no completed memo; and
- keep resolution memos and dependency records internal to the compiler engine.

#### Stage 6.4: immutable revisions and atomic mutation

Introduce snapshot isolation without attempting cross-revision memo validation:

- generalize deterministic value encoding from `PersistableArtifact` to `PersistableValue`, with
  `PersistableArtifact` retained as the artifact-specific marker;
- require every service to declare an explicit stable `ServiceId`;
- require `Service::State` to be a persistable immutable value, while keeping process resources on
  the runtime `Arc<S>`;
- represent a semantic revision with a canonical manifest containing service-state identities,
  service-scoped observation epochs, dependency-key generations, and one publication sequence;
- derive a storage-neutral `RevisionId` from the canonical manifest rather than from a storage
  backend's object encoding;
- let `Compiler` strongly own one current `Arc<Revision>` while every read scope pins its selected
  revision;
- keep immutable artifact content and stable producer recipes compiler-global, but move entity
  bindings and completed memos into each revision's lazily populated derived state;
- record service dependencies as `(ServiceId, ValueId, DependencyGeneration)`;
- allow an entity handle retained from an older revision to pull its stable producer recipe in a
  newer revision;
- serialize mutation callbacks before selecting their base revision;
- stage nested service-state candidates and invalidations with nested rollback;
- give every successful non-empty mutation one shared publication sequence, deduplicating repeated
  invalidations;
- atomically publish the new revision only after a successful synchronous callback;
- preserve the prior revision on callback or publication failure; and
- retain the exact current revision for a callback-based read even when that callback awaits a
  successful mutation.

Obtaining mutable service state marks the nested candidate as changed and requires at least one
affected dependency key. A read-only nested service callback is a no-op, while invalidation without
owned state change remains available directly on `Mutation`. A mutation with no staged state or
invalidations retains the same `RevisionId` and consumes no publication sequence.

Each service owns an observation epoch. Keys not previously invalidated observe revision sequence
zero in that epoch. One mutation assigns its successor sequence to every invalidated key. Rotating
an epoch to represent lost external continuity remains a later service-facing operation, but the
manifest and dependency representation include the epoch now.

The first revisioned execution policy is deliberately conservative: a new revision begins with
empty entity bindings and completed memos, so every reached producer reruns once in that revision.
Compiler-global invocation recipes preserve enough typed, in-process information to pull stable
entity producers on demand. Prior revision memos remain pinned only by prior reads; Stage 6.5 will
make them validation candidates for selective cross-revision reuse and output cutoff.

The durable representation remains deferred to Stage 7, but the accepted mapping is explicit. A
Gitana adapter writes a canonical `revision.manifest` plus referenced state and observation trees,
then compare-and-swap updates a private ref directly to that tree. The compiler `RevisionId` is the
domain-separated hash of the manifest bytes; the Git tree object ID is the address of that backend
encoding. No commit wrapper or mandatory durable history is required. A publication conflict is
surfaced and never replays the `FnOnce` mutation callback automatically.

Review gate:

- reject duplicate Rust service types and duplicate durable `ServiceId` declarations before
  constructing services;
- round-trip framework persistable values and retain concrete decode errors;
- prove no-op mutation identity, callback rollback, nested update rollback, and missing-invalidation
  rejection;
- prove one mutation batches and deduplicates service-scoped generations;
- prove concurrent mutation calls serialize before selecting their base revision;
- prove service observations record the pinned generation in their resolution memo;
- prove a read scope sees its old service state, memo, entity binding, and artifact content after a
  newer revision publishes;
- prove loading an old entity handle in the new revision reruns its stable producer and preserves
  the entity identity while changing its revisioned content; and
- keep the compiler core language-neutral and independent of Gitana.

#### Stage 6.5: recursive validation and semantic output cutoff

Make completed work from the immediately preceding revision available as lazy validation
candidates:

- split revision execution state into a fresh local `DerivedState` and an optional predecessor
  candidate layer;
- retain only the predecessor revision's local layer, never its own candidate, so semantic
  revisions do not form a retention chain;
- let successful work completed later by a pinned predecessor read become visible through the
  shared candidate layer;
- check the current local memo first, validate a predecessor candidate second, and run the resolver
  only when no valid completed result is available;
- compare service dependencies by exact `(ServiceId, ValueId, DependencyGeneration)`;
- recursively bring invocation dependencies current and compare their semantic `ValueId`;
- bring entity producers current and compare their exact `ContentId`;
- treat ordinary resolver failure while validating a dependency as a stale parent candidate, then
  rerun the parent from scratch;
- propagate compiler-engine failures instead of hiding them behind parent re-execution;
- install promoted entity bindings before publishing the promoted memo as the completion marker;
- retain the candidate's canonical dependency record after every recorded identity validates
  unchanged; and
- detect incompatible concurrent entity bindings or completed memos as engine conflicts.

Validation remains pull-driven. Publishing a revision does not traverse the compiler graph, and a
query touches only the candidate subgraph reachable from that invocation. If an invalid leaf
reruns but returns the same semantic output identity, its caller's invocation and entity
observations still compare equal, so the caller promotes without rerunning. A changed output
propagates only until it reaches an equal semantic boundary.

`ResolverImplementation::Ephemeral` is valid for candidates retained by the same frozen compiler
registry. It has no durable identity and therefore cannot be reloaded after a process boundary.
`Version` and `Fingerprint` declarations remain the only durable implementation identities.
Loading persisted candidates is deferred to the storage work.

Concurrent misses are still not coalesced. Competing executions may both validate or rerun, but
only equivalent entity bindings and memo records can converge successfully. This slice also
deliberately retains only one predecessor layer: if an invocation is not reached in the intervening
revision, an older candidate is not carried through it.

Review gate:

- prove an unrelated invalidation promotes both a memo and its entity bindings without rerunning
  an ephemeral resolver;
- prove work completed by a pinned predecessor after successor publication becomes a validation
  candidate;
- prove an invalidated leaf returning equal output reruns only that leaf;
- prove changed leaf output reruns its dependent parent;
- prove ordinary dependency failure invalidates the parent candidate and permits new parent
  control flow to succeed;
- prove candidate retention stops at the immediately preceding local layer;
- retain snapshot isolation for pinned predecessor reads; and
- keep durable candidate hydration and in-flight coalescing out of this slice.

#### Stage 6.6: service-owned mutation and observation continuity

Replace generic raw state mutation with service-specific update facades and make loss of external
observation continuity an explicit revision operation:

- keep `Service` sufficient for runtime-only and externally observed services;
- require `MutableService` only when a service exposes revisioned state-changing operations;
- let each mutable service define a GAT update facade containing its public mutation methods;
- provide that facade a scoped `Observations<S>` capability rather than exposing raw state through
  the compiler API;
- detect semantic state changes by comparing the candidate state's `ValueId` before and after the
  callback;
- reject a changed state when the service method recorded neither keyed invalidation nor namespace
  reset;
- retain nested callback rollback and already-staged state composition;
- expose `Mutation::reset_observations<S>()` for watcher continuity loss without a state change;
- let `Observations<S>::reset()` satisfy state-change tracking for service-wide effects;
- rotate the service's `ObservationEpoch` and clear its key generations on reset; and
- canonicalize reset over every keyed invalidation for that service regardless of staging order.

A reset changes compiler-managed observation metadata, not runtime service configuration. It is
published atomically with the mutation's other state and invalidation changes and consumes the same
single revision sequence. Every dependency recorded under the prior epoch becomes stale, including
keys absent from the current generation map.

Review gate:

- prove ordinary compiler code can mutate service state only through the service-defined facade;
- prove changed state without observation effects is rejected;
- prove a facade method can reset its namespace and satisfy state-change tracking;
- prove a direct reset invalidates a previously observed key without changing service state;
- prove reset subsumes keyed invalidations before and after it and rotates the epoch only once;
- prove callback failure rolls back state, keyed invalidations, and reset together; and
- retain the established recursive validation and output-cutoff behavior after epoch rotation.

#### Stage 6.7: resolved-output forwarding

Allow one resolver to expose the already-resolved result of a nested query without becoming a
second producer of the same artifact:

- represent `Output<O>` as either a produced `O` or a forwarded `O::Resolved`;
- keep `Output::new` as the produced-value constructor;
- add `Output::forward` as the resolved-value constructor;
- expose `as_produced` and `as_forwarded` for explicit mode-sensitive inspection;
- recursively materialize only produced outputs;
- return forwarded outputs without assigning entity IDs from the outer invocation;
- leave the original nested invocation as the producer of every forwarded artifact;
- stage no direct artifact bindings in the forwarding invocation's resolution;
- retain the nested invocation and its artifact observations as ordinary dependencies; and
- apply forwarding to every `OutputValue` shape without an artifact-specific API.

Forwarding is intentionally whole-output. A resolver that needs to combine newly produced values
with previously resolved values should express that composition as another query boundary rather
than silently minting duplicate entities or partially bypassing structural materialization.

Review gate:

- prove produced and forwarded output accessors distinguish the two states;
- prove a forwarding artifact query returns the exact entity produced by its nested query;
- prove the forwarded entity remains loadable;
- prove the outer resolution stages no direct artifact;
- prove the entity's producer remains the nested invocation;
- retain the existing entity assignment behavior for produced outputs; and
- keep forwarding independent of concrete compiler artifact types.

#### Stage 6.8: caller-defined splitting pipeline

Prove the public query API can express a fixed compiler pipeline whose concrete invocation graph
splits according to discovered modules and reconverges at an explicit collection input:

```text
BuildRequest -> ModuleGraph
module name  -> Source -> Ast -> Hir -> ObjectCode
ModuleGraph  -> Set<ObjectCode>
Set<ObjectCode> -> Executable
BuildRequest -> Executable
```

The first seven edges are exact registered query shapes. The final root resolver composes them:
it resolves the module graph, invokes the module branches selected by that graph, passes the
resulting `Set<Entity<ObjectCode>>` explicitly to the link query, and forwards the linked
executable. Pulsars defines the query, collection, entity, and invocation mechanics; every
artifact and the import-discovery policy remain caller-defined language types and resolver code.

The static shape therefore does not prescribe one global entity population. Each `BuildRequest`
has its own invocation identity, module discovery chooses the finite branch set for that
invocation, and unchanged module identities converge on the same branch invocations across
different roots. `Set` gives the link input identity canonical membership semantics: order and
duplicate discovery do not create different links, while added or removed object entities do.

The complete public-API example belongs in an integration test rather than in the compiler engine.
It should use ordinary registered resolver functions and ambient `invoke`/`load` operations only,
so it also verifies that no private orchestration hook or language-specific framework type is
needed.

Review gate:

- resolve two caller-supplied roots whose discovered module sets have different cardinalities;
- prove shared modules retain their object entity identities across those roots;
- prove completed shared code-generation invocations are reused rather than rerun;
- pass the exact caller-assembled `Set<Entity<ObjectCode>>` into the link query;
- prove the root returns the exact executable entity produced by that link invocation;
- load both executable artifacts through the public read API;
- prove each registered edge remains distinguished by its exact input and output shape; and
- keep all example artifact definitions outside the compiler library API.

Later Stage 6 slices must test:

- external-observation epoch restoration across restart;
- implementation-version changes;
- in-memory memo eviction, validated durable memo reload, and non-persistable re-resolution;
- authoritative content retention plus weak-interner and hydration-LRU behavior;
- missing and corrupt cached memos and artifacts;
- deterministic behavior across fresh engine instances.

A diagnostics-only change is not a standalone framework milestone. If diagnostics are a pure
function of an unchanged semantic artifact, they do not change. Separate output-entity dependency
isolation should instead be exercised when a natural language-owned case exists, such as distinct
malformed inputs recovering to the same semantic artifact or an explicit diagnostic-policy
change. Current source spans remain presentation-time data resolved from retained anchors and do
not manufacture a diagnostic content change.

Review gate:

- approve query-shape routing, stable output-entity assignment, typed artifact access, artifact
  encoding, external invalidation, and storage ownership;
- verify that the compiler/artifact crate has no HIR or Excess dependency; and
- defer concurrency until single-process semantics are stable.

### Stage 7: persistence adapters

The storage trait was first proved with an in-memory implementation. The completed Gitana adapter
then implemented that unchanged contract in an optional crate.

#### Stage 7.1: compiler-semantic storage boundary

Define persistence in terms of compiler records rather than the object model of any backend:

- immutable artifact payloads addressed by `(SchemaId, ContentId)`;
- immutable persistable service-state payloads referenced by a revision manifest;
- immutable resolution-memo payloads behind a replaceable cache selector;
- canonical revision manifests addressed by `RevisionId`; and
- compare-and-swap publication of the current semantic revision.

The compiler owns the canonical encodings and validates that decoded records match their semantic
keys. A storage implementation owns I/O, immutable-key conflict detection, publication atomicity,
and its private mapping from semantic identities to backend addresses. Repeating an identical
immutable write is idempotent; finding different bytes at the same semantic key is corruption, not
an overwrite.

The trait does not expose Git blobs, trees, refs, object IDs, or hash algorithms. An in-memory
implementation can keep the semantic records in maps. A Gitana implementation can encode the same
revision as a tree and compare-and-swap a private ref, while retaining the Git tree object ID only
as its backend address. `RevisionId` remains the domain-separated identity of the canonical
manifest and is neither replaced by nor embedded merely to reproduce that Git object ID.

This boundary is intentionally below the query engine's hydration and validation policy. Storage
can report a record as found, absent, conflicting, or corrupt; the compiler decides whether an
absent artifact or memo is an ordinary cache miss, whether a persistable value can be decoded, and
which reachable records must be loaded for one pull.

Review gate:

- prove the same semantic record contract with an in-memory implementation before adding Gitana;
- keep backend object addresses out of compiler identities and public query APIs;
- reject conflicting immutable writes;
- distinguish absence from malformed or identity-inconsistent stored data;
- publish only a fully stored revision through compare-and-swap; and
- leave compaction and historical retention outside the first storage interface.

#### Stage 7.2: scoped publication slot

One attached storage value represents one compiler revision history and therefore one mutable
publication slot. Core storage operations do not take a framework-defined root name, `RootId`,
workspace key, or compiler-catalogue entry. The adapter's construction configuration selects that
slot:

- an in-memory attachment owns one current-revision cell;
- a Gitana attachment selects one private ref namespace containing `records`, `memos`, and
  `current` refs; and
- an application requiring several histories creates several scoped attachments.

Several attachments may share an adapter-owned immutable object pool or repository without making
that sharing visible in the compiler storage contract. Scoping changes only which current revision
is read and compare-and-swap published; semantic artifact, memo, state, and revision identities
remain globally self-describing within their declared domains.

The publication slot is deployment configuration, not a compiler-graph entity. It is unrelated to
caller-supplied root query inputs such as `BuildRequest`, and the core does not persist an
additional binding from those inputs to named roots. This avoids reintroducing the compiler
catalogue or arbitrary root-binding model rejected by the pull-based query design.

Review gate:

- expose current-revision read and publication without a root parameter;
- configure the Gitana private ref outside the core trait;
- permit multiple scoped attachments over one shared backend implementation;
- keep root query inputs caller-supplied; and
- add no durable identity whose only purpose is naming a compiler instance.

#### Stage 7.3: compare-and-swap publication outcome

Concurrent advancement of the scoped publication slot is an expected typed outcome, not a storage
transport failure:

```rust
enum PublishOutcome {
    Published,
    Conflict {
        actual: Option<RevisionId>,
    },
}

async fn compare_exchange_revision(
    &self,
    expected: Option<RevisionId>,
    next: RevisionId,
) -> Result<PublishOutcome, StorageError>;
```

`None` is the initial unpublished state. `Published` means the slot changed atomically from the
exact expected revision to `next`. `Conflict` means it did not change and reports the value
observed by that compare-and-swap attempt. The caller already knows `expected` and `next`, so the
outcome need not duplicate them.

Storage I/O failure, malformed backend state, and an identity-inconsistent record remain
`StorageError`. Contention is separate because it neither indicates corruption nor permits the
storage adapter to choose a retry policy. In particular, the compiler never replays the
application's `FnOnce` mutation callback automatically.

All immutable records needed by `next` are stored before publication. A losing writer may
therefore leave complete but unreachable immutable records behind. That is safe and belongs to
later backend retention or compaction; the failed compare-and-swap neither deletes them nor makes
them current.

Review gate:

- distinguish an empty slot from a published revision;
- atomically publish only on an exact expected match;
- return the observed actual revision on conflict;
- leave the slot untouched on conflict;
- surface backend failure independently of contention;
- never replay the mutation callback; and
- tolerate unreachable immutable records from losing writers.

#### Stage 7.4: conflict refresh

When durable publication loses a compare-and-swap race, the compiler synchronizes to the reported
winning revision before returning the mutation conflict:

1. discard the losing mutation's staged service state, invalidations, and candidate manifest;
2. load and validate the `actual` revision reported by storage;
3. atomically replace the compiler's local current revision with that validated revision; and
4. return `PublishError::Conflict` without replaying the `FnOnce` callback.

The mutation writer permit remains held through this refresh, so another local mutation cannot
select the stale base between conflict detection and installation. Existing reads retain their
pinned `Arc<Revision>` and continue consistently against the older snapshot; reads and mutations
which begin after installation observe the winning external revision.

Adopting an already-published external revision is synchronization, not success of the losing
mutation. The callback's successful value is not returned, and none of its staged changes are
merged into the winner. If the reported revision or one of its authoritative state records cannot
be loaded and validated, the compiler retains its prior local revision and returns a
storage-refresh failure which preserves the publication-conflict context.

This behavior prevents one conflict from leaving the compiler indefinitely stale or requiring a
separate manual reset merely to make later mutations viable. It does not eliminate races: another
external writer may advance the slot again after the observed winner, in which case a later
publication may report another conflict.

Review gate:

- discard every staged effect of the losing mutation;
- install only a completely loaded and validated winning revision;
- keep pinned predecessor reads unchanged;
- expose the winning revision to later local operations;
- return the conflict even after refresh succeeds;
- retain the prior local revision if refresh fails; and
- never retry or merge the user's callback.

#### Stage 7.5: mutation preflight synchronization

`Compiler::mutate` synchronizes with its storage attachment before invoking the synchronous
application callback:

1. acquire the compiler's local mutation writer permit;
2. read the storage attachment's current revision;
3. when it differs from the compiler's local current revision, load and validate it completely;
4. atomically install that revision as the local current revision;
5. invoke the callback against the newly selected base; and
6. store and compare-and-swap publish the callback's candidate.

The writer permit remains held from preflight through publication or failure, so two local
mutations cannot interleave their base selection. Existing reads remain pinned to the snapshots
they already hold. If preflight loading fails, the callback is not invoked, the prior local
revision remains current, and the mutation returns a storage-refresh failure.

Preflight prevents avoidable work against a base already known to be stale. It does not reserve
the durable slot: another compiler may publish after the preflight read or while the callback is
running. The candidate publication therefore still uses exact compare-and-swap, and a losing
publication still follows Stage 7.4's conflict-refresh behavior without replaying the callback.

The durable read fits the existing API shape because `Compiler::mutate` is asynchronous while its
callback remains synchronous. This decision does not add storage I/O to ordinary
`Compiler::read`; read-side freshness is a separate policy.

Review gate:

- synchronize before selecting the callback's base revision;
- hold the local writer permit through preflight and publication;
- do not invoke the callback when preflight refresh fails;
- let already-pinned reads retain their prior snapshots;
- retain compare-and-swap for races after preflight; and
- preserve the synchronous `FnOnce` callback contract.

#### Stage 7.6: explicit read-side refresh

Ordinary `Compiler::read`, root `Compiler::invoke`, and ambient resolver operations use the
compiler's already installed local revision and perform no publication-slot read. Durable
freshness is requested explicitly:

```rust
let outcome = compiler.refresh().await?;
```

`refresh` acquires the same local writer permit as mutation, reads the scoped storage attachment's
current revision, and returns `Unchanged` without loading records when it matches the local
revision. When it differs, `refresh` loads and validates the complete semantic revision before
atomically installing it and returning an `Updated` outcome containing the previous and current
revision identities.

Existing read scopes retain their pinned `Arc<Revision>` and are unaffected. Reads begun after a
successful update pin the installed revision. A failed load or validation leaves the prior local
revision current and returns a storage-refresh error. Refresh performs no query resolution,
mutation callback, merge, or durable publication.

This makes freshness an application policy rather than hidden I/O on every query. An application
may refresh before a build, from a polling loop, or after an adapter-specific backend notification.
Mutation still performs Stage 7.5's mandatory preflight because write correctness cannot rely on
the application having refreshed recently.

Review gate:

- keep ordinary reads and invocations free of publication-slot I/O;
- serialize refresh with local mutation;
- avoid record loading when the revision identity is unchanged;
- install only a completely loaded and validated revision;
- preserve already-pinned snapshots;
- leave the current revision untouched on refresh failure; and
- let applications choose their durable freshness policy.

#### Stage 7.7: asynchronous compiler construction

Compiler construction uses one asynchronous `build` lifecycle for both the default in-memory
storage and a caller-supplied durable attachment:

```rust
let compiler = Compiler::builder()
    .storage(storage)
    .service::<Filesystem>(Some(filesystem_config))
    .build()
    .await?;
```

When `.storage(...)` is absent, the builder creates a fresh in-memory storage attachment. There is
no separate `open` operation and no compiler instance which becomes publicly usable with temporary
default state before durable state is loaded.

`build().await` performs the following sequence:

1. validate and freeze resolver and service definitions;
2. create the internal compiler shell and construct each runtime service;
3. seal the runtime registries;
4. read the scoped storage attachment's publication slot;
5. load and validate the referenced revision and service states when the slot is populated;
6. otherwise construct, store, and compare-and-swap publish the initial revision; and
7. mark the compiler ready and return it only after one complete revision is installed.

Service constructors remain synchronous and continue receiving `WeakCompiler`. Calling `build`
validates definitions and consumes service configuration synchronously before returning its
sendable future, so `Service::Config` need not be `Send`. Storage access begins only after service
construction, while invocation and mutation remain unavailable. If concurrent builders race to
initialize an empty slot, the loser loads and validates the winner rather than exposing its
unpublished initial state. Any construction, storage, decoding, compatibility, or
initial-publication failure drops the incomplete shell and is returned by the build future as
`BuildError`.

Using the same lifecycle ensures that the in-memory adapter proves the persistence contract rather
than bypassing it through a second construction path. The name remains `build` because an empty
and an existing publication slot both construct the same ready compiler; storage population is
not a second object lifecycle.

Review gate:

- make the compiler unavailable until storage initialization completes;
- use the in-memory storage adapter by default;
- exercise the same construction path for in-memory and durable attachments;
- preserve fail-fast service construction and immutable registries;
- adopt a concurrently published initial revision without replaying user code; and
- expose neither a separate `open` phase nor transient default service state.

#### Stage 7.8: static adapter trait and private erasure

The public storage implementation contract is statically dispatched and permits natural
sendable asynchronous methods:

```rust
trait Storage: Send + Sync + 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    fn current_revision(
        &self,
    ) -> impl std::future::Future<
        Output = Result<Option<RevisionId>, Self::Error>,
    > + Send;

    // Other semantic record operations follow the same pattern.
}
```

`CompilerBuilder::storage<S: Storage>(storage: S)` is generic only at the attachment boundary. It
wraps `S` in a private object-safe adapter whose methods return boxed sendable futures. The
completed compiler stores that erased adapter, so `Compiler`, `WeakCompiler`, services, resolvers,
queries, and ambient operations remain independent of the concrete storage type.

This deliberately does not promise public `dyn Storage`: return-position `impl Future` keeps
adapter implementations straightforward but is not object-safe. The framework performs the one
required erasure internally, where it can also attach operation context and preserve the concrete
adapter error. Implementations may use `async fn` or return explicit async blocks without manually
boxing every operation.

The storage I/O boundary already performs dynamic dispatch and asynchronous work, so one boxed
future per operation is an acceptable initial cost. The design introduces neither an
`async-trait` dependency nor a storage type parameter across the compiler API. A later measured
optimization may change the private erasure without changing adapter implementations.

Review gate:

- implement the public trait without boxed futures or `async-trait`;
- require every returned storage future to be `Send`;
- erase the adapter exactly once during builder attachment;
- retain a non-generic `Compiler` and `WeakCompiler`;
- preserve concrete adapter errors through erasure; and
- keep the dynamic representation private.

#### Stage 7.9: storage failures and corruption

The adapter retains its concrete associated `Storage::Error`. Private type erasure wraps that
error with operation and semantic-key context in a cloneable framework error following the same
`Arc<anyhow::Error>` pattern as `ResolveError`:

```rust
#[derive(Clone)]
struct StorageError(std::sync::Arc<anyhow::Error>);
```

`StorageError` supports chain inspection and downcasting, so a Gitana, filesystem, remote, or test
adapter does not translate its failures into a large framework-owned backend enum. The erasure
layer adds which semantic operation failed without using the adapter's Rust type name as durable
identity.

Expected non-success states remain outside that error channel:

- an optional record lookup reports legitimate absence as `Ok(None)`;
- compare-and-swap contention reports `Ok(PublishOutcome::Conflict { actual })`; and
- an idempotent immutable write reports its ordinary existing-record outcome without manufacturing
  an I/O failure.

After successful I/O, the compiler validates canonical encoding and semantic identity. A required
referenced record which is absent, malformed, undecodable, or inconsistent with its declared key
produces a structured, non-exhaustive `StorageCorruption` carried through `StorageError`. This
distinguishes corrupt durable state from both an optional cache miss and the adapter's concrete
transport failure while retaining one contextual error-chain interface. Validation decodes the
typed value, checks its reconstructed content or value identity against the requested key, and
then re-encodes it byte-for-byte. The final comparison rejects alternative representations
accepted by a permissive decoder instead of allowing two encodings to claim one immutable key.

Review gate:

- preserve and downcast the concrete adapter error after type erasure;
- attach operation and semantic-key context;
- keep absence and publication conflict out of the error channel;
- distinguish optional absence from a missing required reference;
- validate every loaded record against its semantic identity; and
- expose structured corruption without defining backend-specific error variants.

#### Stage 7.10: durable memo candidate selection

`(InvocationId, ImplementationId)` is not an immutable memo-record key. The same resolver
invocation and implementation may observe changed dependencies and produce a different valid memo
in another semantic revision. Persistence therefore separates an immutable encoded memo payload
from the replaceable cache entry which selects one candidate:

```rust
fn load_memo_candidate(
    &self,
    invocation: InvocationId,
    implementation: ImplementationId,
) -> impl Future<Output = Result<Option<EncodedMemo>, Self::Error>> + Send;

fn store_memo_candidate(
    &self,
    invocation: InvocationId,
    implementation: ImplementationId,
    memo: EncodedMemo,
) -> impl Future<Output = Result<(), Self::Error>> + Send;
```

The backend may content-address and share the encoded payload internally, but that object identity
does not enter the compiler model. Storing a new candidate may replace the selector's prior value;
different bytes at this selector are not an immutable-key conflict. Revision manifests do not
reference memo candidates, candidate changes do not affect `RevisionId`, and a missing candidate
is an ordinary cache miss.

Every loaded candidate is decoded and validated against the requesting compiler revision,
including its query, implementation, input and output identities, entity contents, nested
invocations, service generations, and required persistable records. A stale but well-formed
candidate is ignored and the resolver runs. Malformed or identity-inconsistent bytes are
corruption. The first implementation retains at most one candidate per selector; a measured need
may later introduce a bounded candidate set without changing memo semantics.

The candidate payload records the recursive output codec identity selected by its output
persistence descriptor. A well-formed candidate using another codec identity is stale for the
requesting resolver entry rather than corrupt; the resolver reruns and may replace the selector.

Because candidate selection is derived cache state, concurrent writers may replace one valid
candidate with another without affecting correctness. No revision-predecessor chain or
history-dependent `RevisionId` is required: any candidate which validates against the current
revision is reusable, regardless of which history originally produced it.

Review gate:

- permit the same invocation and implementation to produce different memos across revisions;
- keep memo payload immutability separate from selector replacement;
- validate a candidate fully before installing any output binding;
- treat an output codec mismatch as a stale candidate;
- treat a stale candidate as a cache miss and malformed bytes as corruption;
- keep candidates outside revision identity and semantic publication;
- start with one candidate per selector; and
- require no durable predecessor chain for cross-revision reuse.

#### Stage 7.11: immutable semantic record operations

Artifact payloads, persistable service-state payloads, and revision manifests share the same
immutable load/store behavior and use one closed semantic key family:

```rust
enum RecordKey {
    Artifact {
        schema: SchemaId,
        codec: CodecId,
        content: ContentId,
    },
    ServiceState {
        service: ServiceId,
        codec: CodecId,
        value: ValueId,
    },
    Revision(RevisionId),
}

struct EncodedRecord {
    key: RecordKey,
    bytes: std::sync::Arc<[u8]>,
}

enum StoreOutcome {
    Stored,
    Unchanged,
    Conflict,
}
```

The storage trait exposes one pair of immutable-record operations:

```rust
fn load_record(
    &self,
    key: RecordKey,
) -> impl Future<
    Output = Result<Option<std::sync::Arc<[u8]>>, Self::Error>,
> + Send;

fn store_record(
    &self,
    record: EncodedRecord,
) -> impl Future<
    Output = Result<StoreOutcome, Self::Error>,
> + Send;
```

`Stored` means the key was absent and now contains those bytes. `Unchanged` means exactly the same
bytes were already present and makes repeated writes idempotent. `Conflict` means different bytes
already occupy the same immutable semantic key; the compiler converts it to
`StorageCorruption`. Store never overwrites that existing record.

`RecordKey` is compiler-semantic and contains no arbitrary string, adapter path, or backend object
address. Codec identity is part of artifact and service-state storage addressing because the same
semantic value may have independently versioned deterministic representations. The compiler
validates bytes against the selected variant before storing and after loading. The adapter uses
the variant only to select its physical namespace and enforce immutable key behavior.

Replaceable memo candidate selectors retain Stage 7.10's separate operations, and the mutable
current-revision slot retains Stage 7.3's compare-and-swap operations. Neither is forced through
the immutable-record API merely to reduce the trait's method count. The first interface provides no
record listing, deletion, history traversal, or compaction operation.

Review gate:

- address each immutable record by a typed semantic variant;
- permit independently versioned codecs without colliding under one immutable key;
- implement one shared load/store contract for identical behavior;
- make identical writes idempotent;
- reject rather than overwrite conflicting bytes;
- validate record identity in the compiler;
- keep replaceable memo selectors and publication outside this API; and
- add no listing or deletion surface before retention policy is accepted.

#### Stage 7.12: derived-cache failure isolation

Durable artifacts and memo candidates are reconstructable query-cache data. Their availability
does not determine whether a resolver can run. Missing records, adapter I/O failures, malformed
candidate bytes, identity mismatches, and immutable artifact conflicts all reject the affected
candidate or publication attempt without failing resolution.

After a resolver returns successfully, durable and local installation proceeds in this order:

1. materialize the complete output into private staged bindings and immutable values;
2. capture the invocation's complete dependency set and construct its memo;
3. validate and atomically install the local content, entity bindings, and in-memory memo;
4. when the accepted resolver implementation and complete output are durable, attempt to store
   every required artifact payload;
5. only if every artifact write succeeds, attempt to store the encoded memo candidate last; and
6. return the resolved output regardless of derived-cache I/O success.

`StoreOutcome::Stored` and `StoreOutcome::Unchanged` permit publication to continue. An adapter
error or `StoreOutcome::Conflict` stops that durable attempt before the memo selector is replaced,
but does not discard the valid local result. Immutable records stored before a later failure may
remain unreachable and are safe.

Local commit precedes cache publication because concurrent executions must first select or validate
the accepted process-local resolution. Publishing before local conflict detection could leave the
losing result as the durable candidate. The inline cache attempt may delay return, but its outcome
cannot change the already accepted result. A later runtime-neutral background policy would require
an explicit lifecycle and is not inferred here.

On reuse, an absent memo candidate or referenced artifact is an ordinary cache hole. An adapter
read error, malformed candidate, incompatible codec, stale dependency, inconsistent identity, or
invalid artifact also makes the candidate unusable and reruns the resolver. A successful rerun may
repair missing records and replace the candidate. Derived-cache problems are never converted into
language diagnostics or resolver errors.

This best-effort policy applies only to reconstructable query-cache operations. Published revision
manifests and service-state records are authoritative compiler history: construction, mutation,
refresh, and history hydration continue to propagate storage and corruption failures.

The first integration retains enough internal context for later structured instrumentation but
adds no cache-specific observer. Cache reporting belongs in a general compiler instrumentation
design beside memo hits, misses, validation, resolver execution, and output cutoff.

Review gate:

- keep authoritative history failures strict;
- treat every derived-cache load problem as a non-gating miss;
- atomically select the accepted local resolution before durable publication;
- store required artifact payloads before their memo candidate;
- never replace a memo selector after one of its artifact writes fails;
- preserve valid local resolution across every derived-cache write failure;
- allow harmless unreachable immutable records after partial storage work;
- skip durable storage unless both implementation and complete output are durable;
- add no language diagnostic or `ResolveError` for cache health; and
- defer a public reporting hook until general compiler instrumentation is designed.

#### Stage 7.13: standalone storage substrate

Implement the accepted storage contract independently of compiler construction and query
execution:

- public `RecordKey`, `EncodedRecord`, `StoreOutcome`, and `PublishOutcome` values;
- a public static `Storage` trait with sendable return-position `impl Future` operations;
- a public `MemoryStorage` adapter;
- clones which share one publication slot;
- new in-memory history attachments which share immutable records and memo candidates while
  retaining independent publication slots;
- private boxed adapter erasure; and
- cloneable contextual `StorageError` preserving concrete adapter failures.

The in-memory adapter uses separate synchronized maps for immutable records and replaceable memo
candidates, plus one synchronized current-revision cell per history attachment. It implements no
compiler validation or codec registry: supplied bytes are opaque to the adapter, immutable record
conflicts are returned as `StoreOutcome::Conflict`, and later compiler integration performs the
semantic checks accepted above.

This slice deliberately leaves the existing synchronous `CompilerBuilder::build`, in-process
revision state, and query execution unchanged. It proves the adapter contract before those systems
depend on it and introduces no Gitana dependency.

Review gate:

- prove optional immutable-record absence;
- prove first store, identical replay, and conflicting replay without overwrite;
- keep artifact, service-state, and revision key families distinct;
- prove memo candidate replacement;
- prove exact empty and populated compare-and-swap behavior;
- prove clones share a slot while new histories share only the record pool;
- preserve and downcast a concrete failure through private erasure;
- pass strict Clippy and rustdoc for the public API; and
- retain all existing compiler behavior.

#### Stage 7.14: codec-scoped immutable record addressing

Correct the standalone storage substrate before compiler integration by making deterministic codec
identity explicit:

- add public `CodecId`;
- require every `PersistableValue` implementation to declare one stable codec identity;
- include `CodecId` in artifact and service-state record keys;
- retain `SchemaId`, `ContentId`, `ServiceId`, and `ValueId` as semantic identities independent of
  persisted representation; and
- let later recursive output persistence descriptors derive their own codec identity from their
  leaf codecs and framework-owned shape encoding.

Changing a codec version can therefore produce different immutable bytes without conflicting with
an earlier representation of the same semantic artifact or service-state value. Revision
manifests record the exact codec identity for authoritative service-state references. Derived memo
payloads record the recursive output codec identity, and a candidate using another codec is stale
rather than corrupt.

Review gate:

- prove codec declaration identity is stable and version-scoped;
- prove two codecs can store different bytes for one semantic artifact identity;
- keep codec identity out of semantic value and query identity;
- require no runtime trait probing or manual compiler codec catalogue; and
- complete this correction before storage participates in compiler construction.

#### Stage 7.15: sealed artifact persistence descriptors

Introduce the artifact-leaf persistence choice without implementing recursive output memo codecs:

- public zero-sized `Transient` and `Durable` descriptors;
- a sealed public `ArtifactPersistence<T>` policy trait;
- required `Artifact::Persistence`;
- `Transient` support for every artifact;
- `Durable` support only for `PersistableArtifact`; and
- explicit transient selections for existing handwritten compiler test artifacts.

The planned `Artifact` derive defaults to `Transient` and selects `Durable` only for an explicit
`#[artifact(persistable)]` declaration. This slice adds no runtime registry, output-shape encoding,
storage I/O, or compiler-builder integration.

Review gate:

- prove a non-persistable artifact can select `Transient`;
- prove a persistable artifact can select `Durable` and round-trip its codec;
- compile-fail a `Durable` artifact without `PersistableValue`;
- keep policy implementation sealed while retaining public artifact extensibility; and
- retain every existing query and mutation behavior.

#### Stage 7.16: canonical framework scalar codecs

Complete deterministic persistence support for the framework's existing inline output leaves:

- canonical empty unit encoding;
- canonical one-byte boolean encoding;
- fixed-width little-endian signed and unsigned integer encodings;
- the existing shared UTF-8 codec for `String` and `Arc<str>`;
- the existing direct byte codec for `Arc<[u8]>`;
- distinct codec identities for semantically distinct numeric types; and
- structured rejection of invalid boolean bytes and non-canonical fixed widths.

This prevents an otherwise durable output such as `(Hir, u32)` from becoming transient merely
because a framework scalar lacks a codec. It adds no additional scalar families, language-owned
text semantics, composite persistence descriptor, memo encoding, or storage I/O.

Review gate:

- round-trip boundary values for every supported integer type;
- round-trip both boolean values;
- reject invalid boolean values and fixed-width lengths;
- prove repeated encoding is deterministic;
- prove signed, unsigned, and boolean codec identities remain distinct; and
- retain shared semantic and codec identities for `String` and `Arc<str>`.

#### Stage 7.17: canonical recursive output codecs

Add a sealed persistence descriptor to every `OutputValue` and implement the framework-owned
encoding of complete resolved output shapes:

- `InlineOutput` for persistable scalar-like leaves;
- `ArtifactOutput` for stable entity handles whose artifact selects `Durable`;
- `CompositeOutput` for `Option`, tuples, `Many`, and `Set`;
- `Transient` for unsupported custom shapes and artifacts without durable payloads;
- all-or-nothing persistence when any recursive child is transient; and
- recursive output `CodecId` derivation from the output `ShapeId`, framework format version, and
  child codec identities.

The canonical payload uses a length-prefixed leaf codec value, a fixed-width `EntityId` for an
artifact handle, a zero-or-one option tag, an element count followed by recursively encoded
members for collections, and declaration order for tuple fields. Decoding must consume the entire
payload. Stored `Set` members must already be in strict `ValueId` order with no duplicate
identities; malformed order is corruption rather than silently canonicalized input.

An output codec mismatch is a stale memo candidate and therefore returns a cache miss without
decoding its bytes. A structurally malformed payload or leaf-codec failure is corruption. Artifact
payload bytes remain separate immutable records and are not embedded in this output encoding.
This slice supplies the typed codec substrate only: compiler execution still performs no storage
load or store.

Review gate:

- round-trip scalar, durable-artifact, optional, tuple, `Many`, and `Set` outputs;
- prove repeated encoding and recursive codec identity are deterministic;
- distinguish output shapes with different structural semantics;
- make a transient leaf render the complete output transient;
- treat a codec mismatch as a cache miss;
- reject invalid option tags, truncation, trailing bytes, and non-canonical set membership;
- preserve concrete leaf decode failures; and
- retain all existing in-process query, mutation, and cutoff behavior.

#### Stage 7.18: typed artifact payload codecs

Replace the artifact descriptor's codec-ID-only hook with one sealed typed codec object:

- `Transient` returns no codec;
- `Durable` returns a codec only through its existing `PersistableArtifact` constraint;
- the codec carries its `CodecId` together with typed encode and decode operations;
- encoding delegates to `PersistableValue` and yields immutable shared bytes;
- decoding reconstructs the concrete artifact and preserves its concrete leaf error; and
- `ArtifactOutput` derives its leaf identity from this same codec object.

This gives a later generic `load<T: Artifact>` enough type-driven behavior to hydrate durable
artifacts without requiring `T: PersistableValue` unconditionally, specialization, runtime trait
probing, or a codec catalogue. Compiler integration will use the codec ID to address
`RecordKey::Artifact`, decode the returned bytes, and then verify the reconstructed artifact's
`ContentId` against that key. The verification and all storage I/O remain outside this slice.

Review gate:

- prove transient artifacts expose no codec;
- round-trip a durable artifact through its descriptor rather than by naming `PersistableValue`;
- prove deterministic encoding and exact codec identity;
- preserve and downcast the concrete artifact decode error;
- derive an artifact output codec from the identical payload codec identity;
- keep the public `Artifact` authoring choice unchanged; and
- retain all existing compiler and storage behavior.

#### Stage 7.19: typed immutable-record validation

Implement compiler-owned artifact and service-state record codecs independently of storage I/O:

- encode durable artifacts as `RecordKey::Artifact` plus their typed codec bytes;
- encode service states as `RecordKey::ServiceState` plus `PersistableValue` bytes;
- decode bytes with the codec selected by the requested Rust type;
- validate the reconstructed artifact `ContentId` or service-state `ValueId` against the key;
- re-encode the reconstructed value and require exact canonical bytes; and
- expose structured, non-exhaustive `StorageCorruption` through cloneable `StorageError`.

The initial corruption variants distinguish codec failure, artifact-content mismatch,
service-state-value mismatch, and non-canonical encoding. A decode failure retains the concrete
codec error in the same error chain, so both the framework corruption category and the
language-owned source remain downcastable. Later integration may extend the non-exhaustive enum
for missing required records and immutable write conflicts.

These helpers receive bytes which a caller has already loaded for an exact semantic key. They do
not call `Storage`, interpret absence, install hydrated values, alter revisions, or change compiler
construction. Optional absence remains a cache-policy decision at the calling layer.

Review gate:

- construct exact artifact and service-state semantic keys;
- round-trip both typed record families;
- retain and downcast a concrete codec failure;
- reject decoded artifact content which differs from its key;
- reject decoded service state whose value differs from its key;
- reject non-canonical bytes even when the selected decoder accepts them; and
- retain all existing storage-adapter and compiler behavior.

#### Stage 7.20: canonical revision manifest codec

Replace the incomplete internal manifest encoder with a versioned, type-neutral value and strict
decoder before revision records participate in storage. One manifest contains its
`RevisionSequence` and a strictly `ServiceId`-ordered list of:

- `ServiceId`;
- service-state `CodecId`;
- service-state `ValueId`;
- `ObservationEpoch`; and
- the content address of a separate dependency-generation snapshot.

The version-two manifest layout is:

```text
manifest :=
    b"pulsars-compiler-revision-manifest"
    u64_le(format_version)
    u64_le(revision_sequence)
    u64_le(service_count)
    service*

service :=
    service_id[32]
    state_codec_id[32]
    state_value_id[32]
    observation_epoch[32]
    generation_snapshot_content_id[32]
```

Each referenced generation snapshot is stored independently under
`RecordKey::DependencyGenerations`:

```text
generation_snapshot :=
    b"pulsars-compiler-dependency-generations"
    u64_le(format_version)
    u64_le(generation_count)
    generation*

generation :=
    dependency_value_id[32]
    u64_le(invalidation_sequence)
```

Generation entries are present only after an invalidation, so their sequences must be nonzero and
no greater than the manifest sequence. The decoder rejects duplicate or descending identities,
unsupported versions, count overflow, truncation, and trailing bytes, then requires exact
canonical re-encoding. It also recomputes the snapshot `ContentId` from the canonical bytes.

Canonical bytes are stored under `RecordKey::Revision(RevisionId)`. `RevisionId` is not embedded
inside its own manifest: the compiler recomputes it from the complete canonical bytes and compares
it with the record key. A mismatch is structured `StorageCorruption`. Each service triple
`(ServiceId, CodecId, ValueId)` references a separate service-state record; state payloads are not
embedded in the manifest. The adjacent generation-snapshot address references its own immutable
record. Generation payloads likewise remain outside the manifest, so revision
identity construction is proportional to the registered service count rather than the accumulated
invalidation-key count.

Successor revisions shallow-share unchanged service entries and generation maps. Only a touched
service rebuilds and stores a generation snapshot. A snapshot is bounded to 4,096 keys; adding a
new distinct key beyond that bound rotates the service's `ObservationEpoch` and clears the map.
That conservative rollover makes every memo observing the old epoch stale once, but prevents
long-running histories from accumulating an unbounded current snapshot.

Review gate:

- prove the fixed manifest offsets and generation-snapshot layout with annotated fixtures;
- include every service state's exact codec identity;
- round-trip one canonical manifest and one content-addressed generation snapshot;
- reject unordered or duplicate services and dependency generations;
- reject zero and future generation sequences;
- reject truncation and trailing bytes;
- reject canonical bytes addressed by a different `RevisionId`;
- embed neither `RevisionId` nor service-state payload bytes; and
- prove unchanged services are structurally shared and generation snapshots remain bounded.

#### Stage 7.21: erased typed service-state hydration

Retain one private hydration descriptor for every registered service:

```rust
struct ServiceStateCodec {
    service: ServiceId,
    codec: CodecId,
    decode: fn(
        expected: ValueId,
        bytes: &[u8],
    ) -> Result<ErasedServiceState, StorageError>,
}
```

`builder.service::<S>()` derives the descriptor from `S::SERVICE_ID`,
`S::State::CODEC_ID`, and a monomorphized decoder which delegates to the typed service-state record
validator before wrapping the result as `ErasedServiceState`. The completed compiler retains these
descriptors by `ServiceId`, independently of its `TypeId`-keyed runtime-service registry. This
provides the manifest-facing durable lookup while preserving ordinary `compiler.service::<S>()`
and `revision.state::<S>()` access.

A later storage-aware build will compare each manifest service and codec with this registry before
loading and decoding its referenced state record. An unknown or missing registered service, or a
well-formed manifest naming a state codec unsupported by the current service implementation, is a
compiler compatibility failure rather than `StorageCorruption`. Multiple historical codecs and
state migration remain a future service-level extension.

This slice changes no public service authoring API, performs no storage I/O, makes no compiler
future asynchronous, and continues constructing the initial in-memory revision exactly as before.

Review gate:

- retain one descriptor for every successfully constructed service;
- key hydration descriptors by durable `ServiceId`;
- expose the exact registered state `CodecId` internally;
- hydrate canonical bytes into the correct erased concrete state;
- preserve typed revision-state downcasting;
- retain both structured corruption and the concrete state decode error;
- retain empty, failed, and duplicate service construction behavior; and
- add no storage read or asynchronous builder transition.

#### Stage 7.22: storage-aware compiler construction

Attach one storage history at the mutable-builder boundary:

```rust
let compiler = Compiler::builder()
    .storage(storage)
    .service::<Filesystem>(Some(filesystem_config))
    .build()
    .await?;
```

`CompilerBuilder::storage<S: Storage>(storage: S)` privately erases the concrete adapter. Omitting
the call creates a fresh `MemoryStorage`, so default and durable construction exercise the same
path while `Compiler` remains non-generic. Calling `build` synchronously validates definitions,
constructs the compiler shell and runtime services, seals their registries, and consumes even a
non-`Send` `Service::Config`. It returns a sendable, owning future which performs storage I/O and
does not expose the compiler until one complete revision is installed.

For an empty publication slot, the build future stores every initial service-state record and the
canonical revision manifest, then compare-and-swap publishes the manifest's `RevisionId`.
`Stored` and `Unchanged` immutable-write outcomes continue normally. `Conflict` becomes
`StorageCorruption::ConflictingRecord`. If another builder wins initial publication, the loser
loads and validates the reported winning revision; its unreferenced immutable records remain
harmless content-addressed data.

For a populated slot, the current manifest record and every referenced service-state record are
required. Absence becomes `StorageCorruption::MissingRecord`; decoding, canonicality, and identity
validation use the existing structured errors. The manifest's service set must exactly match the
registered `ServiceId` set, and each state `CodecId` must match its retained hydration descriptor.
An unknown stored service, a registered service absent from history, or a codec mismatch is an
explicit `BuildError` compatibility failure rather than corruption. Selecting a fresh history
permits the caller to rebuild after any such compiler-configuration change.

Hydration reconstructs the stored revision sequence, typed service states, observation epochs, and
dependency generations. Process-local entity bindings, resolution memos, materialized values, and
invocation execution state begin empty. Constructor-produced candidate states are retained only
for a new history and discarded when a stored revision is successfully hydrated.

This checkpoint stores and reopens the initial revision and retains the erased storage adapter on
the completed compiler. Publishing later mutations, loading persisted artifacts and memo
candidates, and durable garbage collection remain subsequent integration slices.

Review gate:

- provide `.storage(storage)` with a fresh in-memory default;
- return a sendable build future without requiring `Service::Config: Send`;
- store state records before their initial manifest and publication;
- reopen and type-hydrate a canonical existing revision;
- require exact registered/stored service and codec compatibility;
- classify missing references and immutable-key conflicts as corruption;
- preserve adapter errors through `StorageError`;
- adopt a concurrently published initial revision;
- initialize process-local execution state empty on reopen; and
- retain all existing service, resolver, query, and mutation behavior.

#### Stage 7.23: runtime-neutral asynchronous writer gate

Replace the mutation path's blocking writer mutex with a private FIFO asynchronous gate. The gate
uses a standard mutex only while inspecting or changing its short-lived queue state. Once acquired,
a logical `WriterPermit` contains no mutex guard, is `Send`, and may remain alive across storage
await points:

```rust
let _writer = compiler.writer.acquire().await;

compiler.preflight().await?;
let candidate = compiler.stage(callback)?;
compiler.store(&candidate).await?;
compiler.publish(&candidate).await?;
```

An acquisition future registers its current `Waker` when the permit is held. Releasing a permit
wakes the front waiter. A newly polled writer cannot bypass queued writers, and dropping a queued
acquisition removes it; cancelling the front waiter while the gate is available wakes its
successor. Dropping a held permit always releases the gate. These rules make ordinary future
cancellation safe without introducing a Tokio, async-std, or executor-specific dependency.

The gate remains compiler-private synchronization machinery. This checkpoint changes only local
mutation acquisition: callbacks still run synchronously, revisions still publish to the current
process exactly as before, and durable record writes, preflight refresh, compare-and-swap
publication, and conflict refresh remain later slices.

Review gate:

- hold no `std::sync::MutexGuard` across an await point;
- return a `Send` acquisition future and logical permit;
- acquire queued writers in FIFO order;
- prevent newly arriving writers from bypassing the queue;
- remove cancelled waiters and wake a newly exposed front waiter;
- release ownership when a held permit is dropped;
- retain poison recovery for short internal mutex operations;
- add no public API or asynchronous runtime dependency; and
- preserve serialized base selection and all existing mutation behavior.

#### Stage 7.24: shared history loading and error boundary

Move canonical revision loading, service compatibility validation, typed state hydration, and
required-record handling from the construction-only adapter onto one private compiler operation.
Build, mutation preflight, conflict refresh, and explicit read-side refresh then use exactly the
same validation path.

Expose the reusable failure distinction:

```rust
enum HistoryCompatibilityError {
    StoredServiceNotRegistered { service_id: ServiceId },
    RegisteredServiceNotStored {
        service_id: ServiceId,
        service: &'static str,
    },
    ServiceStateCodecMismatch {
        service_id: ServiceId,
        stored: CodecId,
        registered: CodecId,
    },
}

enum HistoryError {
    Storage(StorageError),
    Compatibility(HistoryCompatibilityError),
}
```

`BuildError::History` replaces construction-only copies of the compatibility cases. Publication
uses the same `HistoryError` for preflight and ordinary history operations. Its agreed conflict
surface records all three relevant identities:

```rust
enum PublishError {
    History { source: HistoryError },
    Conflict {
        expected: RevisionId,
        candidate: RevisionId,
        actual: RevisionId,
    },
    ConflictRefresh {
        expected: RevisionId,
        candidate: RevisionId,
        actual: RevisionId,
        source: HistoryError,
    },
    // Existing local revision-construction failures.
}
```

`Conflict` means `actual` was completely loaded and installed before returning the error.
`ConflictRefresh` means loading, validating, or accepting `actual` failed, so the prior local
revision remains installed. Neither outcome returns the callback value, publishes the candidate,
replays the callback, or automatically selects a fresh history.

This checkpoint consolidates the loader and error vocabulary but does not yet perform mutation
preflight, durable candidate storage, compare-and-swap publication, or conflict refresh.

Review gate:

- expose storage failure separately from valid-but-incompatible history;
- preserve structured storage errors and exact compatibility details through error sources;
- use one loader for construction and later synchronization paths;
- keep canonical manifest, required-record, and typed state validation unchanged;
- retain exact expected, candidate, and actual identities in publication conflicts;
- distinguish a successfully installed winner from a failed conflict refresh; and
- change no mutation publication behavior in this checkpoint.

#### Stage 7.25: durable mutation publication

Hold the asynchronous writer permit across the complete mutation transaction:

1. read the attachment's current published revision;
2. when it differs from the local revision, completely load, validate, and install it;
3. invoke the synchronous callback once against that selected base;
4. construct the immutable successor revision;
5. store changed service-state records, touched generation snapshots, and the canonical manifest;
6. compare-and-swap publish the candidate from the exact base identity; and
7. install the candidate locally only after publication succeeds.

A required publication slot unexpectedly returning `None`, an immutable record conflict, adapter
failure, incompatible preflight revision, or malformed durable record becomes
`PublishError::History`. Preflight failure leaves the existing local revision installed and does
not invoke the callback. A callback or local successor-construction failure writes and publishes
nothing.

`PublishOutcome::Conflict { actual: Some(actual) }` discards the callback's successful value and
candidate. The compiler loads `actual` through the shared history loader while still holding the
writer permit. Successful loading installs the winner and returns `PublishError::Conflict` with
the expected, candidate, and actual identities. Failed loading returns
`PublishError::ConflictRefresh` with the same identities and `HistoryError` source while retaining
the prior local revision. `actual: None` after an expected published base violates the storage
publication contract and is reported as a history protocol failure.

All candidate records precede CAS publication. A failed write or losing CAS may therefore leave
immutable, unreachable records in storage without making them current. Later compaction may remove
them. The compiler never deletes such records during the transaction, merges a losing candidate,
returns its callback value, or replays its `FnOnce` callback.

The default `MemoryStorage` follows this durable path too. Reopening its shared history reconstructs
the most recently published service state and revision identity; it no longer relies on a
process-only mutation path.

Review gate:

- synchronize storage before selecting the callback base;
- avoid invoking the callback when preflight fails;
- keep the writer permit through preflight, callback, writes, CAS, and conflict refresh;
- write all immutable records before publishing their manifest identity;
- leave the local base installed on write or CAS transport failure;
- install the candidate only after successful exact CAS;
- install a completely validated conflict winner before returning `Conflict`;
- retain the prior local revision when conflict refresh fails;
- preserve expected, candidate, and actual conflict identities;
- never replay or merge the callback;
- permit harmless unreachable records after failed publication; and
- prove published mutations survive reopening the same history.

#### Stage 7.26: explicit read-side refresh

Expose application-controlled synchronization without adding hidden storage I/O to ordinary reads:

```rust
pub enum RefreshOutcome {
    Unchanged {
        current: RevisionId,
    },
    Updated {
        previous: RevisionId,
        current: RevisionId,
    },
}

impl Compiler {
    pub async fn refresh(&self) -> Result<RefreshOutcome, HistoryError>;
}
```

`refresh` acquires the same asynchronous writer permit as mutation and then uses the same internal
synchronization operation as mutation preflight. A matching storage identity returns `Unchanged`
without loading its manifest or state records. A different identity is completely loaded,
validated, and hydrated before it replaces the local current revision and returns `Updated`.

The identities in `Updated` describe the exact local transition and avoid a second, potentially
racy inspection. Revision identities are content addresses rather than ordered version numbers, so
the outcome says `previous` and `current`, not older and newer.

An absent publication slot after successful compiler construction is a storage protocol failure.
Any slot read, record load, canonical validation, or compiler-definition compatibility failure
returns `HistoryError` and leaves the previous local revision installed. Refresh does not resolve
queries, mutate services, publish records, compare-and-swap the slot, or retry.

Already-open read scopes retain their pinned `Arc<Revision>`. Reads opened after successful refresh
pin the installed revision. Applications may therefore refresh before a build, in a polling loop,
or after a backend-specific notification without changing snapshot isolation.

Review gate:

- share one synchronization operation with mutation preflight;
- serialize refresh against local mutation and other refresh calls;
- return exact unchanged or previous/current identities;
- avoid loading records when the published identity is unchanged;
- install only a completely loaded and validated revision;
- leave local state unchanged on every refresh failure;
- preserve already-pinned read snapshots;
- keep ordinary reads and root invocations free of storage I/O; and
- keep the public refresh future runtime-neutral and `Send`.

#### Stage 7.27: canonical durable memo codec

Define the durable memo representation and canonical binary codec privately inside
`pulsars-compiler`, without changing execution or performing storage I/O. Storage adapters continue
to receive opaque `Arc<[u8]>` candidates selected by `(InvocationId, ImplementationId)` and do not
interpret compiler dependency semantics.

The versioned, magic-prefixed payload is self-describing and contains:

- invocation, query, implementation, and resolved-input identities;
- output codec and semantic output identities;
- the recursively encoded resolved output;
- entity, nested-invocation, and service-generation dependency observations; and
- the schema, stable entity, and content identity of every produced artifact binding.

Dependency entries use strict canonical logical-key order. Their observed content, output, or
generation is not part of that key, so two observations of the same entity, invocation, or service
key are rejected even when they name different observed values. Artifact bindings use strict
`(SchemaId, EntityId)` order and reject duplicate logical entities regardless of content.

Encoding canonicalizes framework-owned input order and rejects duplicate logical keys. Decoding
rejects invalid magic or versions, truncation, impossible counts, unknown dependency tags,
non-canonical ordering, duplicate keys, trailing bytes, and an invocation identity inconsistent
with its query and input identities. Selector matching, typed output decoding, output-identity
validation, dependency validation, and artifact hydration remain responsibilities of the later
reuse layer; failure there rejects the cache candidate rather than compilation.

Review gate:

- expose no durable memo model or codec through the public API;
- retain opaque candidate bytes in `Storage`;
- include identities already present in the replaceable selector;
- make repeated encoding deterministic and independent of input collection order;
- preserve every dependency-generation component exactly;
- reject duplicate logical dependencies and artifact bindings;
- bound untrusted count processing by remaining payload bytes;
- consume the complete payload; and
- change no resolver, storage, or local memo behavior in this checkpoint.

#### Stage 7.28: staged resolution and atomic local commit

Change only the private erased execution boundary. Public resolver functions retain their existing
typed shape:

```rust
async fn resolver(input: Input<I>) -> Result<Output<O>, E>;
```

The typed erased wrapper materializes `Output<O>` into a private `StagedResolution` containing the
resolved erased output, semantic output identity, artifact observations, and still-uninstalled
typed artifact values. It performs no content-store, entity-binding, memo, or storage mutation.
After the wrapper returns, the engine captures the invocation's complete dependency set and submits
the staged resolution to one local `commit_resolution` operation.

Fresh completion requires a borrowed capability from the revision-local in-flight leader for the
same `InvocationId`; production code cannot call the commit boundary without owning that
leadership. Before taking any commit lock it rejects duplicate staged logical entities, including
equal duplicate bindings, and validates staged schema types.

Commit then uses two non-overlapping synchronization phases. First it validates the existing
revision-local bindings and memo, then locks the shared content store to validate and install
immutable content plus stable producer reservations. After releasing that global lock, it holds
the current revision's entity-binding lock while acquiring its memo partition and publishes the
bindings and memo together. Producer reservations make a competing invocation fail before local
publication; exclusive invocation leadership makes a later memo conflict structurally impossible.
Consequently every semantic conflict is discovered before content admission, and no content-store
guard overlaps a revision-local or memo-cache guard. An identical already-completed memo remains
idempotent and returns the installed resolution.

Immediate-predecessor memo promotion uses the same validate-before-apply memo rule while holding
the candidate bindings, current bindings, and current memo store. It therefore cannot promote
entity bindings and then discover a memo conflict.

This checkpoint prepares the transaction boundary only. It does not encode artifact records or
outputs, access memo-candidate storage, change resolver signatures, or alter successful query
semantics.

Review gate:

- keep typed resolver functions source-compatible;
- install nothing from the erased wrapper;
- capture dependencies before local commit;
- require exclusive invocation leadership at the production commit boundary;
- reject duplicate staged logical entities before mutation;
- keep global content locking separate from entity-and-memo publication;
- validate every content, binding, and memo conflict before applying changes;
- make identical concurrent completions idempotent;
- leave no new artifact binding after a memo conflict;
- leave no new memo after an artifact conflict;
- apply the same memo atomicity to predecessor promotion; and
- perform no durable cache I/O in this checkpoint.

#### Stage 7.29: best-effort durable resolution writes

Connect successful local resolution to the write half of the derived cache without yet loading or
reusing a durable candidate. Persistence is eligible only when both conditions hold:

- the registered resolver has a durable `ImplementationId`; and
- the complete output shape has a recursive durable output codec.

The engine passes only that eligibility decision across its private erased-resolver boundary. The
typed wrapper then prepares canonical artifact records while materializing produced artifact leaves
and encodes the resolved output. Ephemeral implementations and output shapes containing any
transient leaf perform neither encoding nor cache I/O.

After resolver success, the engine captures dependencies and atomically commits the staged
resolution locally before accessing storage. A failed or losing local commit writes nothing. Once
the local result is accepted, the engine constructs a private `DurableMemo` from the accepted
output identity, complete dependency observations, artifact bindings, resolved-input identity, and
prepared output bytes.

Artifact records are deduplicated and written in canonical `RecordKey` order. A repeated key with
identical bytes is one write; the internally inconsistent case of one key with different bytes
abandons the cache attempt before storage access. Only `Stored` and `Unchanged` permit the next
record. An immutable-record `Conflict` or adapter error stops the attempt and leaves no memo
candidate for that resolution. Earlier successful artifact writes may remain as harmless,
content-addressed partial cache population.

The opaque memo candidate is written only after every artifact record was accepted. Memo-adapter
failure may therefore leave a complete set of unreachable artifact records. Every record conflict,
encoding rejection, and adapter failure is derived-cache failure: it does not become a
`ResolveError`, roll back local state, emit a language diagnostic, or change the successful value
returned to the caller. Writes remain awaited in this checkpoint; background policy requires a
separate runtime and lifecycle decision.

Review gate:

- keep the public resolver signature unchanged;
- require both durable implementation identity and a completely durable output shape;
- perform no artifact encoding or cache I/O for ineligible resolutions;
- atomically accept the local result before the first cache write;
- persist only the locally accepted resolution;
- encode the self-describing memo from complete input, output, dependency, and artifact identities;
- write deduplicated artifact records once in canonical key order;
- write the memo candidate only after every artifact write is `Stored` or `Unchanged`;
- tolerate partial artifact population without publishing an incomplete memo;
- isolate record conflicts and all derived-cache adapter failures from resolution success; and
- defer durable candidate loading, validation, hydration, and reuse.

#### Stage 7.30: best-effort durable candidate reuse

Connect the read half of the derived cache after current-revision and immediate-predecessor local
memo lookup. The engine attempts storage only when the registered resolver has both a durable
implementation identity and a completely durable output codec. Ephemeral implementations and
transient output shapes retain their zero-I/O path.

The selector lookup uses the exact `(InvocationId, ImplementationId)`. Candidate admission then
requires all of the following:

1. the opaque payload passes the strict canonical memo decoder;
2. its invocation, query, implementation, and resolved-input identities match the request;
3. its output codec matches the typed resolver's complete output codec;
4. the typed erased resolver decodes the complete output and reconstructs the same semantic
   `ValueId` recorded by the memo;
5. every service, nested invocation, and entity dependency still matches the pinned revision;
6. every produced artifact binding has exactly one concrete typed hydrator in the decoded output;
7. every referenced immutable artifact record is present, canonical, decodable by that type's
   artifact codec, and reconstructs the declared `ContentId`; and
8. every forwarded artifact handle not owned by this memo already has a producer and binding in
   the pinned revision.

Nested invocation validation uses the same recursive resolution path as predecessor validation. A
process which has not yet registered that invocation's concrete input recipe rejects the parent
candidate and runs its resolver; that resolver can reconstruct the dynamic graph and independently
reuse child candidates as their typed invocations become known. The durable format does not try to
invert an `InvocationId` or persist arbitrary resolver inputs.

Artifact loads are deduplicated by complete `RecordKey` and attempted in canonical key order.
Multiple produced entities with equal content therefore share one hydrated erased allocation.
Only after output decoding, dependency validation, artifact matching, and every artifact hydration
succeed does the engine submit one staged resolution to the existing atomic local commit. The
candidate path installs no content, producer, entity binding, or memo before that operation.

Selector absence, adapter read failure, malformed bytes, selector or output identity mismatch,
codec mismatch, stale dependency, missing invocation recipe, artifact hole, invalid artifact, and
local candidate-admission conflict all reject only that cache attempt. The resolver then executes
normally; a successful rerun may repair immutable holes and replace the memo selector through
Stage 7.29's write path. No cache rejection becomes a `ResolveError` or language diagnostic.

Review gate:

- attempt durable reads only for a durable implementation and complete output shape;
- validate selector identities before dependency or artifact work;
- decode outputs through the registered resolver's concrete typed boundary;
- require the decoded semantic output identity to match the memo;
- validate dependencies against the pinned revision through the existing recursive pull path;
- match every produced binding to exactly one typed artifact handle;
- require forwarded handles to resolve through already admitted bindings;
- load and decode each distinct artifact record once in canonical key order;
- atomically install the complete hydrated result with the existing local commit;
- leave no partial local state after any candidate rejection;
- treat every derived-cache absence, incompatibility, corruption, staleness, or adapter failure as
  a miss followed by ordinary resolution; and
- defer in-flight coalescing, bounded memo/content retention, cache instrumentation, and richer
  reconstruction of unknown nested invocation recipes.

#### Stage 7.31: revision-scoped in-flight resolution coalescing

Coalesce concurrent work after an exact current-revision memo miss. Each revision's fresh derived
layer owns a runtime-neutral in-flight table keyed by `InvocationId`, so the effective identity is
`(pinned RevisionId, InvocationId)`. A pinned predecessor and its successor never share an
in-flight computation even when they request the same invocation identity.

The first caller claims leadership and performs predecessor validation, durable candidate reuse,
ordinary resolver execution, atomic local commit, and any awaited best-effort cache write. Later
callers for the same entry wait on its eventual cloneable `Result<ResolvedInvocation,
ResolveError>`. No table or waiter mutex guard crosses storage, resolver, or other asynchronous
work.

Cycle detection occurs before consulting the in-flight table. A resolver which invokes its own
ancestor therefore receives the existing structured cycle error instead of following and waiting
on itself. The leader also repeats the current-memo lookup after claiming the entry, closing the
race between the caller's initial fast path and leadership acquisition.

Completion publishes the result to callers already following that attempt, wakes them, and removes
the entry. Successful resolution remains reusable through the ordinary completed memo. Failure is
shared only with existing followers: because it creates no memo and no retained in-flight entry, a
later request retries.

The leader is owned by the caller future rather than a detached runtime task. If that future is
cancelled, dropping its ownership marks the entry abandoned, removes that exact entry, and wakes
all followers. A follower then retries the claim loop and one becomes the replacement leader.
Cancellation after local commit is also safe: the replacement's repeated memo lookup observes the
already accepted result. Dropping a follower merely unregisters its waker and does not affect the
leader or other followers.

Review gate:

- run one resolver for simultaneous identical pulls in one pinned revision;
- give every existing follower the leader's same successful value or `Arc`-backed concrete error;
- remove failed attempts so the next pull executes again;
- transfer leadership after owner cancellation without requiring a runtime or detached task;
- remove cancelled followers without disturbing the computation;
- scope tables to revision-local derived layers;
- retain cycle detection before coalescing;
- hold no synchronization guard across an await point; and
- defer bounded memo/content retention, cache instrumentation, richer unknown-input
  reconstruction, parallel scheduling policy, and SCC scheduling.

#### Stage 7.32: compiler-wide bounded completed-memo retention

Replace each derived layer's unbounded completed-memo map with one registered partition of a
compiler-wide weighted LRU. The public configuration is
`CompilerBuilder::memo_budget(bytes: usize)`, defaults to 64 MiB, and is frozen by `build`. The
budget affects only in-memory completed memos; durable memo candidates and artifact records remain
independent.

The cache key is `(LayerId, InvocationId)`. `LayerId` is process-local and identifies one concrete
derived-state layer rather than one durable `RevisionId`: separately hydrated objects for the same
semantic revision have not necessarily admitted the same entity bindings and therefore cannot
silently share an erased in-memory result. Successor revisions register a fresh layer while
retaining the predecessor's existing layer as their immediate candidate. Dropping the final
`DerivedState` owner purges that layer's remaining indexed entries.

One global budget prevents the current layer, its predecessor candidate, and caller-pinned older
revision layers from each multiplying a nominal per-revision allowance. The cache updates its
least-to-most-recent chain in constant time without a runtime or external cache dependency. Exact
current-layer hits and equivalent existing commits become most recent. Candidate lookup is a
non-touching peek: failed validation cannot keep stale predecessor entries hot. Successful
promotion inserts a distinct current-layer entry as most recent and leaves predecessor recency
unchanged.

Memo weight is an estimated retained byte count computed before the typed output is erased. A
defaulted hidden `OutputValue::retained_heap_size` reports only indirect storage; framework-owned
strings, bytes, options, tuples, `Many`, and `Set` compose that estimate recursively. The memo then
adds its fixed representation, dependency array, artifact-observation array, resolved output's
inline size, and shared-allocation overhead with saturating arithmetic. Artifact contents are
excluded because they have separate authoritative or reloadable ownership. Shared allocations may
be charged conservatively to more than one memo rather than requiring allocation-level accounting.

Before admission, the cache evicts least-recent entries until the incoming weight fits, avoiding
total-weight overflow. A memo larger than the complete budget is returned to its active caller but
not admitted and does not disturb existing entries. A zero budget similarly retains no idle
completed memo while leaving in-flight coalescing and durable reuse operational. Active clones
survive entry or layer eviction through ordinary `Arc` ownership, so real memory may temporarily
exceed the idle-cache budget while work is live.

Cache synchronization is runtime-neutral, recovers internal mutex poisoning, and never crosses an
await point. Local resolution validates content, entity bindings, and memo state in its synchronous
commit boundary. The global content lock is released before revision-local entity-and-memo
publication; the latter holds the entity lock while updating the memo partition so a visible
completed memo has its complete binding set.

Review gate:

- expose one builder-only compiler-wide estimated-byte budget with a 64 MiB default;
- make zero disable only idle completed-memo retention;
- compute recursive type-driven output weight before erasure and after durable decoding;
- exclude separately owned artifact contents from memo weight;
- share one weighted allowance across every live process-local revision layer;
- refresh exact hits and equivalent commits but not predecessor candidate probes;
- insert promoted current entries without heating their predecessor;
- reject oversized entries without evicting useful retained entries;
- purge one layer when its final derived-state owner drops;
- preserve active cloned results through eviction;
- keep semantic conflict validation ahead of content admission and publish bindings with memo
  admission under exclusive invocation leadership;
- retain in-flight coalescing and all existing cutoff and persistence behavior; and
- defer artifact-content reclamation, invocation-recipe reclamation, reloadable-content interning,
  public cache instrumentation, and durable compaction.

#### Stage 7.33: revision-owned transient artifact content

Move authoritative process-local artifact allocation ownership from the compiler-global content
store into revision-local entity bindings. A clean binding retains its `ContentId` plus one
`Arc<StoredContent>` containing the erased typed value and process-local type metadata. Current and
caller-pinned older revisions therefore retain exactly the immutable content needed by their clean
bindings. Staged resolution owns newly produced values until synchronous local commit, while failed
or cancelled production drops those values without publishing them.

The compiler-global content index becomes a weak whole-allocation interner keyed by
`(SchemaId, ContentId)`. Committing equal content upgrades and reuses an existing allocation while
it remains live; a dead weak entry is replaced by the newly staged allocation. Promotion into a
successor revision clones the candidate binding's strong allocation reference. Loading a clean
binding reads that allocation directly, so a binding cannot outlive or lose its authoritative
process-local content.

The final `StoredContent` drop appends its content key to a compiler-local reclamation queue without
locking the interner. A later local resolution commit drains queued keys and removes only entries
whose weak allocation is still dead. If the same address has acquired a new live allocation
meanwhile, that replacement remains interned. This gives eventual dead-key cleanup proportional to
the number of retired allocations rather than scanning every content address on every commit. The
queue is a short synchronous critical section, recovers mutex poisoning internally, and requires no
async runtime or background worker.

Stable producer recipes and the entity-to-producer index deliberately remain compiler-global.
Because `Entity<T>` is a cheap `Copy` identity-only handle, the compiler cannot observe when the
last external copy disappears. Preserving the accepted guarantee that an old handle can pull its
producer in a later revision therefore requires retaining those recipes for the compiler's
lifetime. Recipe reclamation would require a separate API decision: make entity handles owning and
non-`Copy`, or weaken the old-handle loading guarantee.

This stage does not add a strong hydration LRU. Durable records remain independently reloadable,
but decoded allocations are retained by the revision bindings that currently use them and shared
through the same weak interner. Completed memos retain content identities and observations, not
artifact allocations.

Review gate:

- make every clean revision-local entity binding strongly own its immutable allocation;
- make the compiler-global content-addressed index weak;
- reuse one whole allocation for equal live `(SchemaId, ContentId)` values;
- replace dead weak entries when the same content is materialized again;
- preserve content while current, candidate, or caller-pinned revision state retains a binding;
- reclaim the interned wrapper after its final binding or in-progress load releases it;
- enqueue expired keys without acquiring the interner and drain them during later local commits;
- remove dead weak metadata without scanning live content or deleting a newer live replacement;
- keep producer recipes and entity-to-producer identity compiler-global;
- preserve old `Entity<T>` handle loading, cross-revision promotion, durable hydration, atomic
  local commit, cutoff, and in-flight coalescing; and
- defer recipe reclamation, a strong hydration LRU, public cache instrumentation, and durable
  compaction.

#### Stage 7.34: observational compiler statistics

Expose one read-only `Compiler::stats() -> CompilerStats` snapshot without callbacks, an async
runtime, or integration with a particular logging or metrics crate. Statistics are operational
state: reading or updating them never enters revision identity, dependency capture, invalidation,
or durable storage. In particular, statistics are not compiler services because services describe
semantic inputs and runtime capabilities visible to the compiler graph.

Separate cumulative activity from current usage:

```rust
let before = compiler.stats();
let executable = compiler
    .invoke::<Query<BuildRequest, Executable>>(request)
    .await?;
let activity = compiler.stats().since(&before);
```

`CompilerStats::since` subtracts only cumulative counters with saturating arithmetic and returns
`CompilerActivity`; it does not subtract usage gauges. The snapshot groups current memo retention,
content retention, and stable producer-recipe retention independently. Each subsystem produces a
coherent local snapshot using its existing synchronization, but the complete compiler snapshot is
observational rather than a transaction: compilation may progress between sampling subsystems.

Resolution activity distinguishes requests satisfied by current local memos, in-flight leaders,
validated predecessor candidates, validated durable candidates, and actual calls into user
resolver code. Candidate attempts count only when validation or durable lookup actually begins.
Coalesced completions include shared failures because they measure followers receiving the leader's
result rather than successful memo reuse.

Memo activity reports admissions, budget evictions, rejected admissions, and entries purged with
dead process-local layers. Its usage snapshot reports the configured budget, retained estimated
bytes, retained entries, and live layers. Content activity reports live-allocation interner reuse,
new allocations, final-allocation retirement, and reclaimed weak keys; its usage snapshot reports
indexed keys, live allocations, and queued reclamations. Recipe usage reports compiler-global typed
invocation recipes and entity-to-producer associations. Durable activity counts distinct artifact
records and encoded artifact bytes actually returned by storage during candidate hydration.

The first implementation is deliberately aggregate and bounded. It does not retain counters keyed
by `QueryId`, `SchemaId`, or storage error; does not record timings or histograms; and invokes no
user observer on hot paths. These richer facilities may be added after aggregate evidence
demonstrates a need and without changing snapshot semantics.

Review gate:

- expose public non-exhaustive, copyable statistics and activity value types from the crate root;
- keep cumulative activity separate from current usage gauges;
- make `since` return only saturating activity deltas;
- classify local reuse, coalescing, predecessor reuse, durable reuse, and resolver execution at
  their exact resolution branches;
- report memo capacity decisions inside the existing memo-cache critical section;
- report content allocation, retirement, weak-key cleanup, and current whole-allocation retention;
- report durable artifact record loads and encoded bytes only after storage returned a record;
- expose retained compiler-global recipe and entity-producer counts;
- recover internal statistics locks consistently and hold no synchronization guard across await;
- preserve semantic behavior, cache policy, synchronization boundaries, and persistence behavior;
- defer labels, timings, histograms, observers, external telemetry adapters, and a strong hydration
  LRU.

#### Stage 7.35: Gitana tree-ref storage adapter

**Complete.** The optional `pulsars-compiler-gitana` crate implements the accepted `Storage`
contract without changing the compiler core. It pins Gitana revision
`f67d510cc1a623e4756a5e674f4a28adaf69aa86`; that dependency remains confined to the adapter.

One adapter namespace is one complete compiler history and owns three direct tree refs:

```text
refs/pulsars/compiler/<namespace>/records
refs/pulsars/compiler/<namespace>/memos
refs/pulsars/compiler/<namespace>/current
```

The refs point to Git tree objects, not commits. Reflogs are deliberately skipped. Every root
contains a versioned `.format` blob. Immutable record paths retain their complete compiler key
family and identities; high-cardinality content, value, revision, and invocation identities use
two one-byte hexadecimal fan-out levels. Memo candidates are replaceable leaves selected by
invocation and implementation identity.

The small `current` tree has exactly three entries: `.format`, a `revision` blob containing the
raw 32-byte `RevisionId`, and a `records` directory entry pointing at the exact records-tree root
observed during publication. Publication requires the next revision record to exist in that
snapshot before compare-and-swapping the current ref. Reading the current revision validates the
fixed tree shape, format, revision width, attached records root, and referenced revision record.

Record and memo updates use a private persistent tree editor in the adapter. It reads only nodes
along the addressed path, validates Git object kinds, modes, names, duplicate entries, and
file/directory collisions, writes changed ancestors back to the root, and reuses every untouched
subtree object id. A lost ref compare-and-swap reloads and retries. Distinct immutable record
writes therefore merge; competing bytes for one immutable key converge on one `Stored` winner and
one `Conflict`. Replaceable memo candidates retain the last successful ref update. Ref locks,
object failures, and file-store errors remain Gitana failures rather than cache semantics.

The public adapter accepts an owned or shared initialized `Repository` and validates its namespace
before repository access. Namespaces contain 1–64 ASCII characters, begin with an alphanumeric,
and otherwise accept alphanumerics, `_`, and `-`. Clones and freshly constructed adapters over the
same repository and namespace share all state; distinct namespaces share only the repository's
content-addressed object pool.

The conformance suite runs the same base contract against `MemoryStorage` and `GitanaStorage`,
then covers every record family, namespace isolation, concurrent merge and conflict behavior,
memo replacement, exact publication races, direct-tree object shape, path-copy structural
sharing, malformed layouts, `Send` futures, compiler service-state reopening, cross-compiler
refresh, concurrent initial construction, and durable resolver-candidate reuse. Tests use
Gitana's memory file store and require no external `git` executable.

The adapter is append-only in this stage. It performs no deletion, listing, snapshot compaction,
Git commit construction, reflogging, repository garbage collection, or cross-namespace record and
memo pooling. Unreachable objects after lost publication or best-effort cache writes are harmless;
durable compaction remains a separately designed policy.

Stage 7 review gate:

- accept its reachability, publication, corruption, and concurrent-update semantics independently
  of the query engine;
- confirm that no Gitana version requirement reaches the compiler core; and
- keep durable cache compaction outside the first adapter release.

### Stage 8: integration and Excess adoption

#### Stage 8.1: language-agnostic generated modules example

The end-to-end generic example is implemented by the `pulsars-modules-syntax` and
`pulsars-modules` example crates:

```text
grammar -> generated syntax -> parse -> generated lowering -> generated HIR
        -> incremental query -> edit -> measured reuse
```

Generation deliberately has two ordinary Cargo build stages. `pulsars-modules-syntax/build.rs`
builds a string-named `Language` and emits the parser plus typed AST. The downstream
`pulsars-modules/build.rs` uses those generated AST role traits to build a string-named
`LoweringPlan`, then emits typed HIR values and direct Rust lowering functions. Both generated
artifacts are included into explicit language-owned modules with the standard `include!` pattern;
the framework does not need a generation-time Rust module path.

The runtime integration registers these exact query shapes:

```text
ModuleId    -> Source
Source      -> (ParsedModule, SourceLocations, ParseDiagnostics)
ParsedModule -> (HirModule, HirOrigins, LoweringDiagnostics)

BuildRequest -> ModuleGraph
HirModule    -> ObjectCode
ModuleGraph  -> Set<ObjectCode>
Set<ObjectCode> -> Executable
BuildRequest -> Executable
```

`BuildRequest -> ModuleGraph` discovers the caller-selected import closure. The
`ModuleGraph -> Set<ObjectCode>` resolver invokes one existing static module pipeline per discovered
module and forwards the exact caller-assembled entity set. The link resolver owns the executable;
the final root forwards that same entity. Different roots therefore select different finite
invocation subgraphs while shared modules converge on the same source-through-codegen branch.

All module-system semantics stay in the example. `ModuleId`, source lookup, import discovery,
source locations, diagnostics, code generation, and linking are language-owned types and resolver
code. The reusable compiler crate supplies only typed query shapes, entities, ambient composition,
dependency tracking, revisions, services, persistence, and cache mechanics.

The integration uses this persistence boundary:

| Value | Policy | Reason |
|---|---|---|
| `WorkspaceState` | persisted service state | canonical source-map snapshot for one semantic revision |
| `Source`, parsed syntax, locations, and parse diagnostics | transient | reconstructible exact frontend state |
| HIR, origins, and lowering diagnostics | transient | reconstructible generated semantic frontend state |
| `ModuleGraph` and object entity set | transient | caller-selected graph assembly |
| `ObjectCode` and `Executable` | durable | reusable backend products with canonical codecs |

Syntax-backed HIR leaves retain immutable generated AST subtrees. Their HIR identity is derived
through `Syntax::non_trivial()`, so a trivia edit changes exact parsed syntax and locations without
changing the semantic HIR, its origins, lowering diagnostics, object code, or executable. No
language-specific text decoding or scalar interpretation is embedded in the HIR framework.

The workload test uses an `app -> {math, values}` graph where `math -> values`. Test-only wrappers
count calls into the eight real resolver functions, while `Compiler::stats().since(...)` verifies
the corresponding engine activity. These are deterministic resolver-run measurements, not timing
benchmarks:

| Pull after | source | parse | lower | graph | codegen | object set | link | root |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| cold start | 3 | 3 | 3 | 1 | 3 | 1 | 1 | 1 |
| identical pull | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| trivia-only edit in `values` | 1 | 1 | 1 | 1 | 0 | 1 | 0 | 0 |
| semantic leaf edit in `values` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| remove the entry module's imports | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| warm process restart | 3 | 3 | 3 | 1 | 0 | 1 | 0 | 1 |

The warm restart reconstructs the transient frontend and graph assembly from persisted workspace
state, while durable codegen and link candidates hydrate without running their resolver bodies.
The root convenience resolver reruns after its transient dependencies are reconstructed and
forwards the reused link entity. A separate equal-content workload proves that two distinct HIR
producer identities retain distinct `ObjectCode` entity identities while the second codegen commit
performs zero allocations and exactly one live content-interner reuse.

The implemented tests also cover immutable syntax reconstruction, language-owned source-location
identity, exact query-shape registration, different caller roots, shared branch identity,
trivia-versus-semantic artifact identity, warm history reopening, and canonical workspace
round-tripping.

Stage 8.1 completes the common-layer integration gate. It does not authorize moving language
semantics into the reusable crates or beginning the Excess migration implicitly.

#### Stage 8.2: future Excess adoption

Only after separately approving that migration should Excess replace its language-specific
framework pieces with the common layer.

The Excess migration should be incremental:

- map existing syntax and HIR concepts onto the generic authoring API;
- implement generated action traits for genuinely language-specific computations;
- retain semantic passes that do not belong in Pulsars;
- compare diagnostics and HIR output with the existing compiler; and
- measure invalidation and memory retention across representative edits.

## Validation strategy

The framework should fail at the earliest appropriate layer:

| Mistake or failure | Expected detection |
|---|---|
| role does not exist on a generated source type | Rust compile time |
| collection operation used on a singular role | Rust compile time |
| target is unbound or defined incompatibly | plan build |
| product fields conflict or category members are invalid | plan build |
| one action name has inconsistent signatures | plan build |
| fallible construction has no recovery or propagation | plan build |
| category intended as total has no fallback | plan build |
| source is malformed after a committed match | generated runtime diagnostic and recovery |
| incremental query forms a cycle | structured runtime error or declared recovery |
| cached artifact is missing or corrupt | cache miss or structured storage error, as specified |

Required test layers:

- unit tests for plan construction and validation;
- compile-pass and compile-fail tests for generated source typing;
- generated-source snapshots plus compilation of the generated code;
- runtime lowering tests over valid and malformed CSTs;
- representation reuse and cache-retention tests across edits;
- provenance tests showing that a trivia-only edit preserves semantic HIR while updating resolved
  spans;
- incremental query behavior tests;
- persistent-backend conformance tests; and
- end-to-end tests in two generic language fixtures before Excess integration.

`cargo test --workspace` passing is necessary but not sufficient. Generated APIs must also be
inspected for ergonomics, and long-lived cache behavior must be measured.

## Framework acceptance criteria

The first reusable framework slice is complete when:

- two non-Excess generated languages use the same lowering builder;
- output target types are generated from string-named definitions;
- the source side is statically constrained by generated AST types and cardinalities;
- one definition exists per target and recursive references work;
- products, categories, structural matching, syntax-backed leaves, diagnostics, and recovery are
  represented in an inspectable plan;
- generated runtime lowering contains no plan interpreter, dynamic action registry, or generic
  bag-of-values IR;
- incremental lowering demonstrates HIR reuse after a small edit without unbounded cache
  retention;
- every generated target and syntax-backed occurrence can resolve direct, composite, or synthetic
  provenance when that artifact is retained;
- the query engine is independently usable for non-HIR artifacts;
- persistence is optional; and
- no reusable crate contains Excess-specific concepts.

## Explicitly open decisions

The following should not be inferred from the prototype or silently settled during implementation:

- exact builder and crate names;
- exact spellings of structural-pattern, future action, rich-diagnostic, and provenance-override
  combinators not already fixed above;
- whether any future named action belongs in structural lowering rather than a language-specific
  semantic query;
- explicit provenance override API for named actions and HIR transformations;
- whether the plan needs a stable serialized format or only deterministic inspection/codegen;
- concurrency and SCC scheduling;
- durable cache compaction.

Excess adoption has begun at the design-review boundary and identified the two generic prerequisite
slices linked above. The singular-token authoring shape is agreed as
`tokens.recognize(exact("spelling"), || ...)`; it and strict category validation are implemented
and workspace-verified. The Gitana adapter is retained while its compaction policy remains
deferred, and the absence of a concrete structural transformation still does not justify
named-action generation.
