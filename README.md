# pulsars

A **language-agnostic parser generator** for Rust: describe a grammar as ordinary Rust code
and get a lossless, resilient, forking parser from it.

- **Lossless** — the syntax tree keeps every byte of the source (whitespace and comments as
  trivia), so it round-trips exactly. The right shape for formatters, linters, and refactoring
  tools.
- **Resilient** — parsing a malformed document never hard-fails; it recovers into error nodes,
  so editor tooling keeps working on broken input.
- **Forking** — an LL(1) grammar parses straight-line; a genuine conflict is resolved by
  forking the parse and keeping the reading that succeeds, so one engine handles ambiguous
  grammars too, with no separate mode.
- **Compiles to a table** — the builder lowers a grammar to a compact, serializable parse
  table (or generates the whole front-end as source); the runtime just drives that table.

## Crates

| crate | role |
|---|---|
| [`pulsars-syntax`](crates/pulsars-syntax) | the runtime — parse table, driver, green tree, cursor, editor |
| [`pulsars-syntax-builder`](crates/pulsars-syntax-builder) | the grammar DSL and code generator (a `build.rs` dependency) |

## Using it

Depend on both crates (by git until published):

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

## Examples

- [`examples/pulsars-json`](examples/pulsars-json) — the tutorial: a small LL(1) grammar,
  fully generated from `build.rs`.
- [`examples/pulsars-arithmetic`](examples/pulsars-arithmetic) — Pratt precedence-climbing
  expressions and the flat, operator-keyed tree they produce.
- [`examples/pulsars-arrow`](examples/pulsars-arrow) — a deliberately non-LL(1) grammar, there
  to exercise the forking driver.

## License

ISC.
