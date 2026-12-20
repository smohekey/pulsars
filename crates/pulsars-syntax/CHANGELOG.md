# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0](https://github.com/smohekey/pulsars/releases/tag/pulsars-syntax-v0.1.0) - 2026-12-20

### Added

- add miette diagnostic presentation
- content address syntax artifacts
- make generated AST editors thread safe
- add non-trivial syntax views
- add syntax-backed HIR leaves
- add typed structural lowering recognition
- add typed HIR generation and syntax provenance
- greediness is grammar-declared (opt_greedy), not an engine heuristic
- a pratt operator symbol is an arbitrary token sequence (A9)
- name-fallback keywords at any declared position, not just the member led (A8)
- *(builder)* a pratt led carries a Predicate, not a restricted bool (A2)
- *(syntax)* route breaks through the grammar, deleting the engine's own notion
- *(syntax)* add a breaking-trivia mechanism (unused)
- *(syntax)* implement TriviaPolicy as direction plus a splitting modifier
- *(syntax)* canonical trivia-free trees and memoized structural hashes

### Fixed

- *(syntax)* keep entry root under recovery
- scope role sidecars and presentation schemas
- bound role insertions and validate presentation
- bind Pratt role boundaries to syntax nodes
- address role boundary review findings
- record role boundaries per syntax node
- *(syntax)* recognise Unicode line breaks, and keep diagnostics where the parser put them
- *(syntax)* keep a seam-crossing CRLF together, and precompute replay's mode lookahead
- *(syntax)* lex a boundary run in the upcoming mode, and divide it once
- *(syntax)* two defects found by review — re-lexed trivia, and an unbumped format version
- *(syntax)* make the token kind the single source of truth for trivia
- *(cache)* rehash keys correctly when the intern table grows
- clear the remaining clippy lints, workspace clean under -D warnings
- clear the remaining clippy lints in pulsars-syntax
- clear the clippy lints this branch is responsible for
- address four defects found by an external review
- *(driver)* diagnose truncated Pratt operands instead of accepting them

### Other

- *(deps)* bump the cargo group with 4 updates ([#2](https://github.com/smohekey/pulsars/pull/2))
- harden CI, release automation, and repository hygiene ([#1](https://github.com/smohekey/pulsars/pull/1))
- Allow concurrent syntax editor reads
- real README, crate-level docs, fundamentals, CI, publish metadata (slice C)
- remove verified-dead surface and fix doc rot (slice A)
- finish the naming sweep (slice 10 leftovers)
- *(driver)* make a right-recursive rule parse in linear time
- purge the last language-specific comments; allowlist to zero (slice 11)
- *(pratt)* neutralize the ternary middle-operand justification (A10)
- *(syntax)* unify zero-width guards behind a composable Predicate
- *(examples)* cover the six untested engine features
- *(syntax)* guard both engine crates against language-specific vocabulary
- Ask the zero-width guard about width, not about offset
- Leave trailing trivia with what follows a zero-width close
- remove the derive macro; test languages come from the builder
- cargo fmt --all
- *(syntax)* remove the id-stream parsers
- *(syntax)* drop strip_trivia's predicate parameter
- differential-test the two parsers, and fix the divergence it found
- correct the stale claims about which parser actually runs
- retire the weak/strong AST framing
- remove the unbuilt WIT / value-view machinery
- Initial commit: pulsars lossless syntax workspace
