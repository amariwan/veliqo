# Repository engineering
ci:
    cargo xtask ci

workflow-lint:
    actionlint
    zizmor --min-severity high .github

features-check:
    cargo hack check --workspace --all-targets --each-feature --locked

verify:
    cargo xtask verify

architecture-check:
    cargo xtask ci architecture

# Documentation
diagrams:
    cargo xtask docs generate

diagrams-check:
    cargo xtask docs check

docs-generate:
    cargo xtask docs generate
    cargo xtask docs readiness

docs-check:
    cargo xtask docs readiness --check-if-present
    cargo xtask docs check
    cargo xtask docs examples
    cargo xtask docs package
    RUSTDOCFLAGS="-D warnings -D missing-docs" cargo doc --workspace --all-features --no-deps --locked
    cargo test --workspace --all-features --doc --locked
    cargo xtask docs site

# Optional contributor-only style check; it is not a release gate.
docs-markdown:
    cargo xtask docs markdown

docs-site:
    cargo xtask docs site

# Publication and release
candidate-verify snapshot=".publication/rc-v0.0.1":
    cargo xtask publication verify "{{snapshot}}"

candidate-check snapshot=".publication/rc-v0.0.1":
    cargo xtask publication check-source "{{snapshot}}"

candidate-build output:
    cargo xtask publication build "{{output}}"

publication-check:
    cargo xtask publication check

release-plan:
    cargo xtask release plan

# Verification
formal:
    cargo kani -p veliqo-domain --features experimental-safety-kernel
    cargo kani -p veliqo-core
    cargo kani -p veliqo-persistence --harness cache_records_round_trip
    cargo xtask verify formal --output target/trust-evidence/tla.json

crash-simulation:
    cargo xtask verify isolated -- cargo test -p veliqo-persistence --test journal_simulation --locked

# Native process-crash recovery on a disposable APFS image.
apfs-recovery:
    bash scripts/verify_apfs_recovery.sh

apfs-space:
    bash scripts/verify_apfs_space.sh

apfs-access-bench:
    bash scripts/bench_apfs_volume.sh

safety-kernel:
    cargo test -p veliqo-domain --features experimental-safety-kernel --lib --test safety_kernel_adversarial --locked
    cargo bench -p veliqo-domain --features experimental-safety-kernel --bench safety_kernel

safety-mutants state:
    cargo xtask verify safety-mutants --state "{{state}}" --reuse

mutants:
    cargo mutants --package veliqo-domain --features experimental-safety-kernel --file crates/domain/src/opstate.rs --exclude-re 'proofs::' --timeout 120 --no-shuffle --output target/trust-mutants
    cargo mutants --package veliqo-core --file crates/core/src/chunking.rs --exclude-re 'proofs::' --timeout 180 --no-shuffle --output target/trust-mutants-core

# Agent harness
agents-check:
    cargo xtask agents check

agents-eval:
    cargo xtask agents eval --strict

agents-doctor:
    cargo xtask agents doctor

agents-metrics:
    cargo xtask agents metrics

agents-lessons:
    cargo xtask agents lessons

skills-list:
    cargo xtask agents list

agents-context task:
    cargo xtask agents context "{{task}}"

handoff-check file:
    cargo xtask agents handoff-check "{{file}}"

handoff-conflicts +files:
    cargo xtask agents conflicts {{files}}

verify-handoff file workspace=".":
    cargo xtask agents verify-handoff "{{file}}" --workspace "{{workspace}}"

# Code discovery and context
graph:
    cargo xtask agents graph build

graph-update:
    cargo xtask agents graph update

graph-sync:
    cargo xtask agents graph sync

graph-status:
    cargo xtask agents graph status

graph-check:
    cargo xtask agents graph validate --strict

graph-query query:
    cargo xtask agents graph query "{{query}}"

graph-bench:
    cargo xtask agents graph benchmark

graph-metrics:
    cargo xtask agents graph metrics

graph-hooks:
    graphify hook install

search pattern:
    cargo xtask agents search "{{pattern}}"

symbol name:
    cargo xtask agents symbol "{{name}}"

references name:
    cargo xtask agents references "{{name}}"

read file:
    cargo xtask agents read "{{file}}"

agent-test:
    rtk test cargo xtask verify isolated -- cargo test --workspace --all-features --locked

agent-errors +command:
    rtk err {{command}}

# Dependency hygiene
deps-check:
    cargo xtask deps check

deps-upgrade:
    cargo xtask deps upgrade

deps-security:
    cargo xtask security check

deps-unused:
    cargo xtask deps unused

deps-duplicates:
    cargo xtask deps duplicates

quality-check: architecture-check agents-check
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings -D clippy::todo -D clippy::unimplemented -D clippy::dbg_macro -D clippy::mem_forget
