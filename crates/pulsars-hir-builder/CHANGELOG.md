# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0](https://github.com/smohekey/pulsars/releases/tag/pulsars-hir-builder-v0.1.0) - 2026-12-20

### Added

- add miette diagnostic presentation
- add syntax-backed HIR leaves
- add typed structural lowering recognition
- generate direct HIR lowerers
- add lowering outcome policies
- add HIR provenance runtime
- add typed HIR generation and syntax provenance

### Fixed

- harden generated support names
- address role boundary review findings
- *(hir)* align recovery and capture codegen

### Other

- *(deps)* bump the cargo group with 4 updates ([#2](https://github.com/smohekey/pulsars/pull/2))
- harden CI, release automation, and repository hygiene ([#1](https://github.com/smohekey/pulsars/pull/1))
- Support recursive families with multiple categories
- Add singular token recognition
