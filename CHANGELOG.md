# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Initial Rust workspace for the Veliqo storage optimizer SDK and CLI.
- Whole-file deduplication planning with BLAKE3 content hashing.
- Native APFS transparent compression support with configurable algorithms.
- Partial deduplication support for Linux Btrfs and XFS where capabilities allow.
- Incremental scanning with persistent fingerprints and content plans.
- Adaptive optimization profiles, resource pressure controls, and optional watch mode.
- Cooperative cancellation, progress reporting, and JSON reports (`schema_version: 1`).
- Safety-focused execution model with identity revalidation, journaling, and dry-run mode.
- Release verification of the packaged SDK from an independent external consumer (`cargo xtask release consumer`), publication-order checking, and prerelease tag tiers (`v<version>-<suffix>`) distinct from the exact stable tag.

### Fixed

- Release tag validation: the prerelease tier documented in `readiness` was unreachable because only the exact tag was accepted.
- Publication index check: tracked agent tooling and verification history are now classified as internal (kept in the repository, excluded from release archives) instead of failing as unclassified; `CHANGELOG.md`, `ROADMAP.md`, composite GitHub action, mission resource-benchmark data and `vce-01.3-mutations.json` are publishable.
- Platform qualification documentation distinguishes supported, experimental, read-only/trial and unsupported capabilities.
