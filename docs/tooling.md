# Documentation and diagram tooling

## Decisions

| Tool | Use in Veliqo |
| --- | --- |
| [Mermaid](https://mermaid.js.org/) | Chosen for small GitHub Markdown diagrams, including sequence, state, flow and entity relationships. |
| [mdbook-mermaid](https://github.com/badboy/mdbook-mermaid) | Official mdBook preprocessor, pinned in the documentation workflow. GitHub renders the same Mermaid fences natively. |
| [D2](https://d2lang.com/) | Strong layout and SVG export; no second diagram language is needed for current views. |
| [LikeC4](https://likec4.dev/) | Connected architecture models and generated views; defer until model navigation warrants another toolchain. |
| [Structurizr](https://structurizr.com/) | C4 model tooling and DSL; defer because current views fit Markdown. |
| [C4 Model](https://c4model.com/) | Conceptual context, container and component levels; not a renderer. |
| [Graphviz](https://graphviz.org/) | Useful for automatic graph layout; Cargo dependency views currently fit Mermaid. |
| [Vega-Lite](https://vega.github.io/vega-lite/) | Declarative statistical charts; current evidence uses a small deterministic SVG generator. |

[Diátaxis](https://diataxis.fr/) separates learning, task guides, reference and
explanation. [Rustdoc](https://doc.rust-lang.org/rustdoc/) owns API contracts;
[Cargo](https://doc.rust-lang.org/cargo/reference/manifest.html) owns package
metadata. [Vale](https://vale.sh/), [Lychee](https://github.com/lycheeverse/lychee)
and [Markdownlint](https://github.com/DavidAnson/markdownlint) offer prose and
link checks. Veliqo runs Markdownlint with a pinned CLI and validates Mermaid
fences deterministically in xtask. External links are checked separately on a
schedule.

## Website

[Starlight](https://starlight.astro.build/) offers rich navigation and
components but adds an Astro application. [mdBook](https://rust-lang.github.io/mdBook/)
provides local search, responsive themes and code highlighting with a smaller
toolchain. The optional mdBook site reuses this repository's Markdown. GitHub
remains the primary place to browse source and diagrams. mdBook and
mdbook-mermaid are documentation build tools only. No site is published by the
build.

The site title and API reference use the workspace version. Each build includes
Rustdoc from the same checkout; build an older release from its tag to view that
release's documentation. The site does not host a version archive.

## Commands

From the repository root:

~~~sh
cargo install --locked mdbook-mermaid --version 0.17.1
npm install --global markdownlint-cli2@0.24.2
just diagrams
just diagrams-check
just docs-check
~~~

GitHub renders Mermaid fences natively. The site build requires mdBook 0.5.4,
mdbook-mermaid 0.17.1 and Rust; Markdownlint runs independently of diagram
validation. `just docs-check` validates generated files, links and Mermaid
sources, lints Markdown, compiles examples and builds the site. Run
`cargo xtask docs generate` after changing public commands, SQL, workspace
membership or capabilities. Review generated changes. `cargo doc` and doctests
validate API documentation; see [contribution guidance](../CONTRIBUTING.md).
