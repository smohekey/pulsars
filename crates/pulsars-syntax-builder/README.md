# pulsars-syntax-builder

The **grammar front-end** for [pulsars](https://github.com/smohekey/pulsars): a builder DSL
that describes a language in ordinary Rust, plus the code generator that turns it into a
parser.

Compose terminals (`token`, `regex`) and rules (`seq`, `alt`, `repeat`, `opt`, and the
`pratt` precedence-climbing family) into a `Language`, then either compile it to a
[`pulsars-syntax`](https://crates.io/crates/pulsars-syntax) parse table or generate the whole
front-end — table, lexer, kind enums, and a typed AST — as source from a `build.rs`, so a
language ships as plain code with nothing hand-written.

The engine is language-agnostic; grammar-shape mistakes are reported as a `LanguageError`
rather than panicking.

See the [repository](https://github.com/smohekey/pulsars) for complete `build.rs` grammars.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
