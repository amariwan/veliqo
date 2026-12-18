# Agent architecture

`AGENTS.md` is the project entry point. The registry at
`.agents/registry.toml` describes skills, activation phrases and paths.
The Rust implementation in `xtask/src/agents.rs` checks registry consistency,
ranks skills and evaluates routing. `xtask/src/handoff.rs` validates handoffs
and conflicts. The Codex hook calls the same Rust task runner.

```sh
cargo xtask agents check
cargo xtask agents context "Review APFS journal recovery"
cargo xtask agents eval --strict
cargo xtask agents doctor
```
