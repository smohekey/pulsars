# pulsars

A **language-agnostic parser generator and incremental compiler framework** for Rust.
Describe a grammar and HIR as ordinary build-time Rust, generate a typed parser and direct
lowering code, then compose compiler stages as pull-driven incremental queries.

- **Lossless** — the syntax tree keeps every byte of the source (whitespace and comments as
  trivia), so it round-trips exactly. The right shape for formatters, linters, and refactoring
  tools.
- **Resilient** — parsing a malformed document never hard-fails; it recovers into error nodes,
  so editor tooling keeps working on broken input.
- **Forking** — an LL(1) grammar parses straight-line; a genuine conflict is resolved by
  forking the parse and keeping the reading that succeeds, so one engine handles ambiguous
  grammars too, with no separate mode.
- **Typed generation** — the builders generate concrete AST and HIR types plus direct Rust
  lowering functions; there is no runtime lowering interpreter or generic bag-of-values IR.
- **Incremental** — typed resolvers form a static compiler pipeline while each caller chooses
  the concrete input graph. Immutable artifacts, semantic identity, invalidation, caching, and
  optional persistence are handled by the common runtime.

## Crates

| crate | role |
|---|---|
| [`pulsars-syntax`](crates/pulsars-syntax) | the runtime — parse table, driver, green tree, cursor, editor |
| [`pulsars-syntax-builder`](crates/pulsars-syntax-builder) | the grammar DSL and code generator (a `build.rs` dependency) |
| [`pulsars-hir`](crates/pulsars-hir) | runtime support for generated HIR values, semantic identity, diagnostics, and provenance |
| [`pulsars-hir-builder`](crates/pulsars-hir-builder) | typed lowering-plan builder and direct HIR/lowering code generator (a `build.rs` dependency) |
| [`pulsars-presentation-miette`](crates/pulsars-presentation-miette) | optional owned `miette::Diagnostic` presentation for generated lowering diagnostics |
| [`pulsars-compiler`](crates/pulsars-compiler) | language-neutral incremental queries, artifacts, revisions, services, caching, and persistence contracts |
| [`pulsars-compiler-gitana`](crates/pulsars-compiler-gitana) | optional Gitana-backed durable compiler storage using namespaced, path-copied Git trees |

The layers compose without depending on language-specific semantics:

```text
grammar -> generated parser and typed AST
        -> generated HIR and direct lowerer
        -> incremental language-owned compiler stages
```

The HIR and compiler crates are experimental `0.1` APIs. The accepted architecture,
implementation stages, and intentionally deferred decisions are recorded in the
[`compiler framework plan`](docs/compiler-framework-plan.md).

## Using it

For parser generation, depend on both syntax crates (by git until published):

```toml
[dependencies]
pulsars-syntax = { git = "https://github.com/smohekey/pulsars" }

[build-dependencies]
pulsars-syntax-builder = { git = "https://github.com/smohekey/pulsars" }
```

Describe the grammar in `build.rs` and generate the front-end into `OUT_DIR`. A tiny
calculator — numbers joined by a left-associative `+`, built as a Pratt (precedence-climbing)
rule:

```rust
use pulsars_syntax_builder::{
    infix, named_regex, named_token, node, pratt, rule, terminal, trivia_regex,
    Grammar, Language, Rule, Terminal,
};

fn number() -> Terminal {
    terminal("Number", || named_regex("Number", "[0-9]+"))
}
fn plus() -> Terminal {
    terminal("Plus", || named_token("Plus", "+"))
}
fn ws() -> Terminal {
    terminal("Ws", || trivia_regex("Ws", r"[ \t\r\n]+"))
}
fn binary() -> Rule {
    node("binary") // the Pratt product node; the climb fills it in
}
fn expr() -> Rule {
    rule("expr", |_me| pratt(&number(), [infix(&plus(), &binary(), 5, 6)]))
}

fn calc() -> Language {
    Grammar::build((), |language| {
        language.name("calc").root(expr()).trivia(vec![ws()])
    })
    .expect("valid grammar")
}

fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("calc.rs"), calc().generate().unwrap()).unwrap();
    println!("cargo::rerun-if-changed=build.rs");
}
```

Include the generated code and parse. Everything below (`table`, `Calc`, `token_id`,
`rule_kind`) is generated — nothing is hand-written:

```rust
include!(concat!(env!("OUT_DIR"), "/calc.rs"));

let table = table();
let (tree, diagnostics) =
    pulsars_syntax::parse::<Calc, _, _>(&table, "1 + 2 + 3", token_id, rule_kind);

assert_eq!(tree.text(), "1 + 2 + 3"); // lossless: the source round-trips
assert!(diagnostics.is_empty());
```

## Generated HIR and incremental compilation

HIR generation follows the same `build.rs` pattern as grammar generation. A lowering plan has
one string-named definition per output target, while its matching and construction inputs are
statically constrained by the generated AST types. The builder emits conventional concrete HIR
types and direct lowering functions into `OUT_DIR`.

Generated lowering diagnostics remain structured, cached artifacts containing logical syntax
anchors rather than byte spans or rendered English. The generated zero-sized `hir::Vocabulary`
maps their schema-scoped IDs back to the names already used by the grammar and lowering plan.
`pulsars-presentation-miette` combines that vocabulary with current source text and generated
source locations:

```rust
use pulsars_presentation_miette::{HirPresenter, PresentationContext};

let context = PresentationContext::new("main.lang", source, locations);
let diagnostics = HirPresenter::<hir::Vocabulary>::present_all(
    &lowering_diagnostics,
    &context,
)?;
```

The adapter returns owned diagnostics and neither renders nor logs them. Applications choose their
own miette handler. Automatic messages omit diagnostic codes; compiler authors can build custom
presentations with `presentation()` and `label()`. Lowering target and typed-capture articles are
inferred at build time and can be steered with `.article(Article::A)`, `.article(Article::An)`, or
`.article(Article::None)`.

The incremental layer is independent of syntax and HIR. A language registers async resolvers for
exact typed query shapes such as `Source -> ParsedModule`, `ParsedModule -> HirModule`, and
`HirModule -> ObjectCode`. Resolver bodies may invoke other query shapes, so a fixed compiler
pipeline can split across a caller-selected module graph and converge at a final artifact.

Compiler persistence is backend-neutral. `pulsars-compiler` includes an in-memory attachment;
`pulsars-compiler-gitana` implements the same contract over an initialized Gitana repository.
Each configured namespace is one complete compiler history, represented by direct `records`,
`memos`, and `current` tree refs. The compiler core exposes no Git object identity or ref naming.

The [`pulsars-modules-syntax`](examples/pulsars-modules-syntax) and
[`pulsars-modules`](examples/pulsars-modules) examples form the complete reference pipeline:

```text
grammar -> syntax -> AST -> lowering -> HIR
        -> module graph -> object code -> executable
```

Their tests demonstrate shared module branches, trivia-insensitive semantic cutoff, targeted
recomputation after edits, content sharing, and warm restart from durable compiler records.

## Examples

- [`examples/pulsars-json`](examples/pulsars-json) — the tutorial: a small LL(1) grammar,
  generated AST accessors, generated HIR, lowering, diagnostics, and provenance.
- [`examples/pulsars-arithmetic`](examples/pulsars-arithmetic) — Pratt precedence-climbing
  expressions and the flat, operator-keyed tree they produce.
- [`examples/pulsars-arrow`](examples/pulsars-arrow) — a deliberately non-LL(1) grammar, there
  to exercise the forking driver.
- [`examples/pulsars-modules-syntax`](examples/pulsars-modules-syntax) — generated parser and
  typed AST for the multi-module compiler example.
- [`examples/pulsars-modules`](examples/pulsars-modules) — generated lowering and HIR integrated
  with a splitting incremental compiler pipeline.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
