# Agent compatibility

The Codex hook runs `cargo xtask agents hook` through `.codex/hooks.json`.
It provides session guidance and blocks common direct destructive commands.
It is not a security boundary: shell expansion and indirect execution can
bypass it. Run `cargo test -p xtask --locked` for hook regression tests.

OpenCode can run local evaluation tasks through the configured Ollama provider.
Use `cargo xtask agents doctor` to discover installed tools.
