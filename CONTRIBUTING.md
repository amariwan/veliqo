# Contributing to Veliqo

Build with the Rust toolchain declared in [Cargo.toml](Cargo.toml). Use a
throwaway directory or disposable filesystem for native mutation tests. Keep
user files and unrelated workspace changes intact.

Read the [code guidelines](docs/code-guidelines.md) and
[project invariants](INVARIANTS.md) before changing code. Record approved MUST
exceptions in the [exception register](docs/code-exceptions.md).

## Development

~~~sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --all-features --locked
~~~

Native filesystem tests need the corresponding operating system and volume.
A successful cross build does not verify native mutation or recovery.

## Dependencies

Dependency changes must keep the release, fuzz and merkle-lab workspaces
current. Shared requirements live in `[workspace.dependencies]`; anything that
cannot use the newest stable version is justified in
`dependency-exceptions.toml`.

~~~sh
just deps-check       # freshness, duplicates, MSRV floor, exception hygiene
just deps-upgrade     # apply upgrades, then re-run the gates
just deps-security    # RustSec advisories and deny policy
just deps-unused      # cargo machete in every workspace
just deps-duplicates  # duplicate and legacy Windows shims
~~~

See [dependency policy](docs/reference/dependencies.md) for the current graph
and the documented exceptions.

## Documentation

Update behavior, examples and reference material in the same change. Give each
new workspace crate a README and a manifest `readme` entry. Document public
APIs with their errors, invariants and platform restrictions; document unsafe
contracts at the boundary. Record significant design decisions in an ADR.
Performance claims need a reproducible measurement and its limits.

Install the documentation tools with `cargo install --locked mdbook-mermaid --version 0.17.1`
and `npm install --global markdownlint-cli2@0.24.2`.
With Just, mdBook and mdbook-mermaid installed:

~~~sh
just diagrams
just docs-generate
just docs-check
just docs-site
~~~

The check validates generated files, links and Mermaid sources, lints Markdown,
compiles examples and validates Rustdoc. GitHub renders the same Mermaid fences
natively. For native checks, use the commands in
[tooling](docs/tooling.md). External link checks require network access:
`cargo xtask docs check --external`. Never publish the site as part of a
local build.
