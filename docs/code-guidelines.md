# Veliqo Code Guidelines

v1.1-en | 2026-12-18 | Small by design. Clear by intent. Maintainable by default.

Engineering standard for the Veliqo workspace, adapted from the AXVORA draft.
Sections 1–14 are normative for new and changed code. Section 15 describes the
quality gates and definition of done. Section 16 is informative.

[INVARIANTS.md](../INVARIANTS.md) takes precedence. The priority order is data
integrity, correctness, security, maintainability, readability, then performance.
The enforcement labels below describe the required method. They do not imply
that every check is already automated. Report gaps and existing violations
when relevant, and record exceptions in [the exception register](code-exceptions.md).

## 0. Legend

Format: `ID LEVEL rule [enforcement]`

- LEVEL: **M** = MUST, **S** = SHOULD (deviation allowed with written reason in PR)
- Enforcement: `lint` compiler/Clippy, `ci` CI job, `review` reviewer, `human` human approval
- If a tool can check it, the tool checks it. Reviews and agents cite rules by ID.

## 1. Governance (GOV)

- GOV-01 M Applies to all Veliqo crates, tools, contributors and agents. [review]
- GOV-02 M Priority: Data integrity > Correctness > Security > Maintainability > Readability > Performance. Performance is measured, never assumed. [review]
- GOV-03 S SHOULD rules allow deviation with a written reason in the change or PR. [review]
- GOV-04 M Exceptions to MUST rules are logged in [code-exceptions.md](code-exceptions.md): rule ID, owner, risk, expiry date, evidence. No silent exceptions. [review]

## 2. Architecture (ARC)

- ARC-01 M Separate domain logic from I/O and frameworks. [review]
- ARC-02 M Keep crate dependencies acyclic. Use public contracts across crate boundaries. [ci]
- ARC-03 S Capabilities are optional (features) and independently testable. [review]
- ARC-04 M Record relevant architecture decisions in `docs/adr/` (context, decision, consequences). [review]
- ARC-05 M No abstraction without concrete need (two real uses or proven demand). [review]

## 3. Clean Code (CLN)

- CLN-01 M One coherent responsibility per file, module, function. [review]
- CLN-02 M Precise English names (`token_validator.rs`, not `utils.rs`). No `utils`, `helpers`, `common`, `misc`. [review]
- CLN-03 S Guide values: 300 lines/file, 40 lines/fn. Exceeding triggers review, not mechanical splitting. [lint, review]
- CLN-04 M No god functions/modules, needless wrappers, duplication, hidden side effects. [review]
- CLN-05 S Comments explain why and invariants, not what. [review]

## 4. Types and Rust (TYP)

- TYP-01 M Newtypes for domain IDs, enums for states, `Result` for errors, `Option` for absence. [review]
- TYP-02 M Validate at system boundaries (parse, don't validate). Encode invariants in types. [review]
- TYP-03 M No panics for expected errors. `unwrap`/`expect` in prod paths only with proven invariant and reason. [lint]
- TYP-04 M No unchecked casts. `TryFrom` over `as`. [lint]
- TYP-05 M No panicking indexing on external data. Use `get()`. [lint]
- TYP-06 S Minimal visibility, small traits, idiomatic ownership. No needless clones or complex generics. [review, lint]
- TYP-07 M Forbid `unsafe` where possible. Confine necessary native operations to reviewed boundaries, with a `SAFETY` comment, soundness review and Miri where supported. [lint, human]

## 5. API and Compatibility (API)

- API-01 S Rust API Guidelines as reference. [review]
- API-02 M Document public APIs incl. error, panic, side-effect contracts. [lint]
- API-03 M SemVer. Breaking changes need explicit approval and deprecation path. [ci, human]
- API-04 M Define MSRV and feature matrix per crate, verify in CI. [ci]
- API-05 M No silent changes to serialization, CLI or protocol contracts. [review, ci]

## 6. Errors and Reliability (ERR)

- ERR-01 M Typed errors with cause chains. `thiserror` in libs, `anyhow` only in binaries. [review]
- ERR-02 M No secrets in error messages. [review]
- ERR-03 M Bound network and external I/O waits where supported. Use bounded retries with backoff and jitter; preserve filesystem safety on cancellation. [review]
- ERR-04 M Graceful shutdown, cancellation, backpressure. No unbounded queues. [review]
- ERR-05 M No swallowed errors (`let _ =` on `Result` needs reason). [lint]
- ERR-06 M Retryable operations are idempotent. [review, ci]

## 7. Async (ASY)

- ASY-01 M No blocking I/O on executor threads (`spawn_blocking`). [review]
- ASY-02 M No lock held across `.await` without reason. [lint]
- ASY-03 M Tasks have clear lifetime and shutdown contract (`JoinSet`/`TaskTracker`). No uncontrolled background tasks. [review]
- ASY-04 M Review cancellation safety, races, deadlocks. [review]
- ASY-05 S Default runtime: tokio. Deviation via ADR. [review]

## 8. Security and Privacy (SEC)

- SEC-01 M Deny by default, least privilege, secure defaults. [review]
- SEC-02 M Keep user and filesystem scope isolation explicit and cover it with negative tests. [ci, review]
- SEC-03 M Validate input, parameterize queries. [review]
- SEC-04 M No secrets in repo, logs, fixtures. Use `secrecy`/`zeroize` types. [ci, review]
- SEC-05 M No home-grown crypto. Vetted libraries only, Security review. [human]
- SEC-06 M No disabled TLS checks, no AuthZ bypasses. [review, ci]
- SEC-07 M Threat model for every new trust boundary (short, in PR or ADR). [review]
- SEC-08 M Timestamps in UTC. [review]

## 9. Data and Migrations (DAT)

- DAT-01 M Explicit data ownership. Document transaction boundaries and consistency model. [review]
- DAT-02 M Versioned migrations. Test upgrade, failure, recovery. [ci]
- DAT-03 M Destructive migrations need approval and backup strategy. [human]
- DAT-04 M Access persisted data through its owning module and documented schema contracts. [review]
- DAT-05 M Personal data only under control (purpose, retention, deletion documented). [review]

## 10. Dependencies (DEP)

- DEP-01 M Reuse first: check internal and maintained OSS before building. [review]
- DEP-02 M Vet new deps: license, origin, maintenance, advisories, transitive cost. [ci, review]
- DEP-03 M No git-branch pins in releases. [ci]
- DEP-04 M Lockfile per repo policy (binaries: commit). Pinned `rust-toolchain.toml`. Reproducible CI builds. [ci]
- DEP-05 M Release artifacts include SBOM and provenance according to the release policy. [ci]

## 11. Testing (TST)

- TST-01 M Behavior-oriented tests for every domain-relevant function/module, prioritized by risk. [review]
- TST-02 M Regression test per bugfix, integration test per feature, E2E for critical paths. [review]
- TST-03 M Cover success, failure, boundaries, negative authorization, isolation. [review]
- TST-04 M Deterministic: controlled time and randomness, no order or network dependence. [ci]
- TST-05 S Fuzz/property tests for risky parsers and invariants. [ci nightly]
- TST-06 M No fake assertions, hidden skips, manipulated fixtures. Ignored tests need ticket reference. [review]
- TST-07 S Mutation testing (`cargo-mutants`) on critical crates. Coverage is a signal, not proof. [ci nightly]
- TST-08 S Provider conformance against real/certified test providers where needed. [ci]

## 12. Performance (PER)

- PER-01 M Reproducible benchmarks with hardware, version, workload. p95/p99, throughput, CPU, memory as needed. [review]
- PER-02 M No invented measurements. [review]
- PER-03 M Profile before optimizing. [review]
- PER-04 S Resource budgets per capability. [review]

## 13. Observability and Docs (OBS, DOC)

- OBS-01 M Structured logs, metrics, traces. Default: `tracing`. [review]
- OBS-02 M Correlation without sensitive data. No unbounded label cardinality. [review]
- OBS-03 M Separate health and readiness. Failures must be diagnosable. [review]
- DOC-01 M Keep README, rustdoc, runnable examples, ADRs current. [ci]
- DOC-02 M Document config, deployment, API changes in the same change. [review]
- DOC-03 M No false production-ready or security claims. [review]

## 14. Process (REV, REL, AGT, MAC, TEC)

### 14.1 Review (REV)

- REV-01 M Small coherent changes. No unrequested mass refactors. [review]
- REV-02 M Review the full diff. Security-critical changes need independent review. Auth, crypto, migrations need a human. [human]
- REV-03 M Never overwrite others' changes. No force-push or release without approval. [ci, human]
- REV-04 S Conventional Commits. Track tech debt visibly (issue label `tech-debt`). [review]

### 14.2 Release (REL)

- REL-01 M CI enforces gates. Protected branches, minimal workflow permissions. [ci]
- REL-02 M Artifacts only from verified sources, with SBOM and signature/provenance per policy. [ci]
- REL-03 M For published crates verify packaging and registry-only builds (`cargo package`). [ci]
- REL-04 M Document rollback and compatibility. Releases need approval. [human]

### 14.3 Agents (AGT)

- AGT-01 M Before changing code: read local rules, baseline, relevant tests.
- AGT-02 M No invented results. Never alter tests to hide failures. No unvetted OSS adoption.
- AGT-03 M Final report: changed files, tests run with results, risks, open items. Gate status: PASS, FAIL, BLOCKED.
- AGT-04 M Missing tools, providers or independent review = BLOCKED, never PASS.
- AGT-05 M No automatic publishing or policy changes without authorization.

### 14.4 Multi-Agent Collaboration (MAC)

Delegate by expertise. Review independently. Integrate responsibly.

Triggers (MAC mandatory if any applies) include auth/authz/crypto, database migrations, public API or protocol changes, new trust boundaries and multi-repo changes. Small isolated changes may use MAC-07. Delegate only when authorized by the active execution environment. If required independent review is unavailable, report it as blocked.

- MAC-01 M Architect splits trigger tasks into work packages: owner, interfaces, dependencies, acceptance criteria.
- MAC-02 M Trigger tasks are never owned end to end by a single agent.
- MAC-03 M Implementer and final reviewer differ. QA checks actual test results, Security checks security-relevant changes.
- MAC-04 M Parallel work only on independent tasks with clear file/worktree ownership. No concurrent edits to the same files.
- MAC-05 M Coordinator integrates, resolves conflicts, runs the full gate. Partial passes do not replace integration checks.
- MAC-06 M Every agent reports changes, tests, evidence, risks, open items.
- MAC-07 S Small isolated changes may be done by one agent. Gates still apply.
- MAC-08 M Agents get minimal context and permissions. Never bypass approvals, security rules, review duties.
- MAC-09 M Same-family model reviewers share blind spots. Auth, crypto, migrations additionally need human review (REV-02).

Core roles: Architect (contracts, ADRs, integration), Rust Engineer
(implementation, types, API), Security Engineer (threat model, isolation,
review), QA Engineer (independent tests and gate evidence), DevOps/SRE
(CI, observability, recovery). Roles may be fulfilled by people or authorized
agents, subject to independent review requirements.
Optional, on demand: Cryptography, Distributed Systems, Performance, Database, AI, Compliance/Privacy (no legal certification), DevEx.

Handoff format: task, owner, files, changes, checks run, results, risks, open dependencies. One owner per work package.

### 14.5 Token and Context Efficiency (TEC, tool-neutral)

- TEC-01 M Define scope, acceptance criteria, relevant paths first. Targeted file/symbol/dependency search. Full repo scans only for justified audits.
- TEC-02 M Progressive disclosure: keep `AGENTS.md` concise, with core rules and pointers to sections here and to skills. Aim for fewer than 80 lines. Read relevant mandatory rules before implementing.
- TEC-03 M Activate only needed experts. No redundant analyses.
- TEC-04 M Handoffs carry scoped task, relevant files, interfaces, acceptance criteria, confirmed results as compact evidence. No chat transcripts.
- TEC-05 S Scale reasoning effort by risk: low for routine, high for architecture, security, hard bugs.
- TEC-06 S Keep shared instructions stable for prompt caching, assume no guaranteed savings. Compress context at milestones, keep open risks and decisions.
- TEC-07 M Keep full logs locally. In agent context prefer errors, warnings, summaries. Never filter exit codes, failed tests, security findings.
- TEC-08 M On budget limits stop in a controlled way with a reproducible checkpoint. Never skip tests, reviews, security gates for cost.
- TEC-09 S Track runtime, usage, agent count, retries, passed gates per work package. Claim savings only against measured baselines.

## 15. Quality Gate, No-Gos, Definition of Done

### 15.1 Lint configuration

The following is a target configuration for crates that can forbid unsafe code.
Check the existing workspace and native boundaries before applying it. Workspace
lint inheritance and individual exceptions require review. The examples do not
assert that these lints are currently enabled.

`Cargo.toml`:

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
missing_docs = "warn"          # "deny" for published crates

[workspace.lints.clippy]
all = { level = "deny", priority = -1 }
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
as_conversions = "deny"
todo = "deny"
unimplemented = "deny"
dbg_macro = "deny"
let_underscore_must_use = "deny"
await_holding_lock = "deny"
allow_attributes_without_reason = "deny"
too_many_lines = "warn"
```

`clippy.toml`:

```toml
too-many-lines-threshold = 40
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-indexing-slicing-in-tests = true
```

Crates adopting the workspace lint configuration set `[lints] workspace = true`. Use `#[allow(..)]` only with `reason = "..."` where the lint level permits it. Native crates need an explicit, reviewed unsafe-code policy.

### 15.2 Gates

Fast gate (local, per work package, affected crates):

```bash
cargo fmt --all -- --check
cargo clippy -p <crate> --all-targets --locked -- -D warnings
cargo test -p <crate> --locked
```

Full gate (CI, before merge):

```bash
cargo fmt --all -- --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo test --workspace --doc --locked       # needed if nextest runs unit tests
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo deny check                            # advisories, licenses, bans, sources
cargo audit                                 # optional, deny covers advisories
cargo semver-checks                         # public library crates
cargo hack check --rust-version --workspace # MSRV
```

- Mutually exclusive features: explicit feature matrix instead of `--all-features` (`cargo hack --feature-powerset` or fixed list).
- Check default, minimal and supported platform builds.
- Risk-based extras: Miri, fuzzing, mutation testing, packaging, provider integration, load tests.
- Missing tool or external provider = BLOCKED, never PASS.

No feature without tests. No fix without regression coverage. No merge without verification.

### 15.3 Workflow

1. Check scope and baseline.
2. Load relevant rules, define work packages with owner and reviewer.
3. Research existing solutions (DEP-01).
4. Implement, add tests.
5. Run fast gate per work package.
6. Independent reviews by risk.
7. Integrate, run full gate.
8. Final report: PASS/FAIL/BLOCKED, evidence, open risks.

No approval with missing mandatory evidence. Existing gaps must be reported with their scope and must never be treated as passing checks.

### 15.4 Absolute No-Gos (merge blockers, no exception path)

- God functions, catch-all modules, cyclic dependencies (CLN-04, ARC-02)
- Bypassing security checks, committing secrets (SEC-04, SEC-06)
- Panics for expected errors, unjustified `unsafe`, blanket lint suppression (TYP-03, TYP-07, GOV-04)
- Deleting/weakening tests or inventing results (TST-06, AGT-02)
- Unbounded resources, swallowed errors, uncontrolled retries (ERR-03..05)
- Breaking changes without approval, unvetted deps, license violations (API-03, DEP-02)
- Unauthorized releases, destructive changes, false security claims (REL-04, DAT-03, DOC-03)

### 15.5 Definition of Done

- [ ] Requirements and domain contracts met
- [ ] Responsibilities, names, types, dependencies checked
- [ ] Tests and regression tests present and green
- [ ] Format, lints, build, docs, security gates green
- [ ] Compatibility, migrations, operational risks checked
- [ ] Independent review done per risk
- [ ] Evidence and remaining limitations documented

## 16. Sources and Changelog (informative)

References from the AXVORA draft: microsoft.github.io/rust-guidelines, google.github.io/styleguide/rustguide.html, google.github.io/eng-practices, csrc.nist.gov/Projects/ssdf, cheatsheetseries.owasp.org (Software Supply Chain Security), rust-lang.github.io/api-guidelines, doc.rust-lang.org/style-guide.

The AXVORA draft is a synthesis, not a certification. Veliqo retains its own safety invariants and release gates. Line thresholds are review guides.

- 1.1-en: Veliqo adaptation of the English AXVORA draft. Preserves rule IDs and adds project safety, review and enforcement boundaries.
- 1.0: first consolidation (German).

Status: guidelines adopted for Veliqo. Automation is limited to the checks actually configured in the workspace and CI. The lint examples are targets. Line thresholds are review guides, not hard limits.
