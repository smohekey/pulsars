# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0](https://github.com/smohekey/pulsars/releases/tag/pulsars-syntax-builder-v0.1.0) - 2026-12-20

### Added

- add miette diagnostic presentation
- generate modules example frontend
- expose immutable generated syntax snapshots
- make generated AST editors thread safe
- add syntax-backed HIR leaves
- add typed structural lowering recognition
- generate direct HIR lowerers
- add typed HIR generation and syntax provenance
- *(builder)* report a nested pratt() as a LanguageError, not a panic
- greediness is grammar-declared (opt_greedy), not an engine heuristic
- a pratt operator symbol is an arbitrary token sequence (A9)
- name-fallback keywords at any declared position, not just the member led (A8)
- *(builder)* a pratt led carries a Predicate, not a restricted bool (A2)
- *(builder)* composable guard combinators; decouple the break escape (A1)
- *(syntax)* add a breaking-trivia mechanism (unused)
- *(builder)* add `generate_strict` for grammars meant to stay LL(1)
- *(examples)* add pulsars-arithmetic, a Pratt expression language
- *(examples)* add pulsars-json, the first end-to-end example language
- *(syntax)* canonical trivia-free trees and memoized structural hashes

### Fixed

- *(hir)* ignore error-recovery nodes in exact keyword recognition
- harden repeated role generation
- harden generated support names
- scope role sidecars and presentation schemas
- bound role insertions and validate presentation
- bind Pratt role boundaries to syntax nodes
- address role boundary review findings
- record role boundaries per syntax node
- *(codegen)* emit the fallthrough directly for a terminal-less lexer mode
- *(builder)* FOLLOW-seed a cast tail by its own mode, not mode 0 (A7)
- *(syntax)* make the token kind the single source of truth for trivia
- clear the remaining clippy lints, workspace clean under -D warnings
- address four defects found by an external review

### Other

- *(deps)* bump the cargo group with 4 updates ([#2](https://github.com/smohekey/pulsars/pull/2))
- harden CI, release automation, and repository hygiene ([#1](https://github.com/smohekey/pulsars/pull/1))
- Validate category member shapes
- real README, crate-level docs, fundamentals, CI, publish metadata (slice C)
- pin the VERSION-byte rejection and specific recovery diagnostics
- remove verified-dead surface and fix doc rot (slice A)
- *(builder)* spell out the opt_greedy guard-bypass footgun
- finish the naming sweep (slice 10 leftovers)
- *(builder)* rename OperatorPosition::Cast to TailRule (slice 10)
- purge the last language-specific comments; allowlist to zero (slice 11)
- *(pratt)* neutralize the ternary middle-operand justification (A10)
- *(syntax)* unify zero-width guards behind a composable Predicate
- *(examples)* cover the six untested engine features
- *(syntax)* guard both engine crates against language-specific vocabulary
- cargo fmt --all
- *(syntax)* remove the id-stream parsers
- *(builder)* one `generate` entry point, plus `is_ll1`
- retire the weak/strong AST framing
- remove the unbuilt WIT / value-view machinery
- Add named_as for explicit Many-role mutator names
- Check all generated AST method names for collisions
- Reject colliding singularized role-mutator names
- Singularize Many-role collection mutator names
- Rename Fixity enum to OperatorPosition
- Initial commit: pulsars lossless syntax workspace
