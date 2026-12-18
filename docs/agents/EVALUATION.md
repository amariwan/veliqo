# Agent evaluation

```sh
cargo xtask agents check
cargo xtask agents eval --strict
cargo xtask agents eval-suite validate
cargo xtask agents eval-suite run --execute --model ollama/MODEL --config compact --limit 1
cargo xtask agents eval-suite summarize target/agent-evals/results.jsonl
cargo xtask agents graph metrics   # token, latency and accuracy evidence
```

The routing suite measures skill selection against fixed cases. The engineering
suite copies a fixture to a temporary directory, seeds a defect, runs OpenCode
only with explicit execution, and grades the named test independently. Test
sections are fingerprinted before and after the agent run. Choose baseline,
compact or full instructions and a bounded task and time budget.

Discovery metrics compare a Graphify query with a ripgrep baseline on fixed
probes: token cost, latency, retrieval accuracy, task time, and incremental
indexing time. Results are written to `target/agent-discovery/metrics.json` and
are machine-dependent; compare runs on the same host.
