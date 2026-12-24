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
