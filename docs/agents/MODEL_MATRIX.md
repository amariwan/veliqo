# Local model capabilities

```sh
cargo xtask agents models list
cargo xtask agents models probe --execute --model MODEL
cargo xtask agents models ask --execute --model DECISION_MODEL --ask "Choose the safest option"
cargo xtask agents graph "Which modules own journal recovery?"
```

Model discovery queries the local Ollama server. Probes record latency and
token counts for structured output, instruction following, Rust, architecture
and security. Architecture and security answers require manual review.
Graphify requires an existing repository graph. RTK can reduce command output
where the installed tool supports the command.
