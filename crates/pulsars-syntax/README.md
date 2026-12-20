# pulsars-syntax

The **runtime** for [pulsars](https://github.com/smohekey/pulsars) parsers: a
language-agnostic, lossless, resilient, forking parse engine.

Given a serialized parse table (produced by
[`pulsars-syntax-builder`](https://crates.io/crates/pulsars-syntax-builder)) and an input
string, it produces a **green tree** that keeps every byte of the source — whitespace and
comments as trivia — so the input round-trips exactly. Malformed input recovers into error
nodes rather than failing, and the byte-level driver forks only at genuine grammar conflicts,
so one engine serves LL(1) and ambiguous grammars alike.

Read the tree with a `Cursor`, edit it by stable `Handle` through a `SyntaxEditor`, and
(de)serialize the table so a compiled language ships as bytes.

See the [repository](https://github.com/smohekey/pulsars) for grammars and end-to-end
examples.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
