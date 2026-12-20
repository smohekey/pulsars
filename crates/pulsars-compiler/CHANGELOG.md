# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0](https://github.com/smohekey/pulsars/releases/tag/pulsars-compiler-v0.1.0) - 2026-12-20

### Added

- expose compiler statistics
- reclaim expired content entries
- scope artifact content to revisions
- bound completed memo retention
- coalesce in-flight resolutions
- reuse durable resolution candidates
- persist durable resolution candidates
- define canonical durable memo codec
- refresh compiler histories explicitly
- publish durable compiler mutations
- share compiler history loading
- add async compiler writer gate
- open compiler storage histories
- retain service state codecs
- add canonical revision manifests
- validate immutable compiler records
- add typed artifact codecs
- add canonical output codecs
- add canonical scalar codecs
- add artifact persistence descriptors
- add compiler storage substrate
- forward resolved compiler outputs
- let services own state mutation
- validate compiler revisions lazily
- add immutable compiler revisions
- reuse completed resolution memos
- add compiler invocation kernel
- add static compiler shell

### Fixed

- invalidate disappeared entity dependencies
- scope persisted records by codec

### Other

- *(deps)* bump the cargo group with 4 updates ([#2](https://github.com/smohekey/pulsars/pull/2))
- harden CI, release automation, and repository hygiene ([#1](https://github.com/smohekey/pulsars/pull/1))
- Clarify stable compiler recipe retention
- Harden incremental revision and resolution commits
- stage compiler resolutions atomically
- prove caller-defined splitting pipelines
