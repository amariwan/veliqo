# JSON Report (`--json`)

`veliqo --json ...` prints one JSON object to stdout (progress/warnings remain on stderr).

## Schema (v1)

Top-level fields:

- `schema_version` (number): currently `1`.
- `tool` (string): `"veliqo"`.
- `version` (string): crate version.
- `dry_run` (bool): whether no files were mutated.
- `interrupted` (bool): whether SIGINT interrupted execution.
- `paths` (string[]): input paths.
- `scan`: `files`, `dirs`, `logical_bytes`, `allocated_bytes`, `unshared_bytes`, `unreadable_dirs`, `skipped_protected_files`, `skipped_open_for_writing`, `storage_observed_files`, `storage_unknown_files`, `shared_logical_bytes`, `backing_extent_bytes`.
- `plan`: `duplicate_files`, `groups_and_singles`.
- `actions`: `cloned_files`, `cloned_bytes`, `dedupe_freed_bytes`, `compressed_files`, `compressed_before_bytes`, `compressed_after_bytes`, `incompressible_files`, `incompressible_bytes`.
- `warnings`: `kept_changed_files`, `still_shared_files`, `still_shared_bytes`, `partial_groups`.
- `skipped`: array of `{ reason_code, message, count }`.
- `space`: `free_before_bytes`, `free_after_bytes`, `freed_estimated_bytes`,
  `physical_reclaimed_bytes`, and `volumes` with per-volume observations.
- `duration`: `scan_ms`, `scan_ns`, `plan_ms`, `execute_ms`, `total_ms`.
- `efficiency`: scoped CPU, payload, process and device write observations,
  allocation accounting, scheduling decisions, throughput and ratios. Missing
  observations are `null`; device host writes include other activity.

`scan_ns` measures discovery and eligibility processing after initial setup;
`scan_ms` is the same duration rounded down to whole milliseconds. Scan
throughput uses `scan_ns`, including in previews. An empty scan with a positive
duration reports zero bytes per second; a zero duration reports `null`.
`total_ms` covers the run, while `efficiency.wall_seconds` measures the SDK's
observation interval. Optimization throughput uses that wall interval.

`duplicate_files` counts all members of duplicate content groups, including
the retained source. `groups_and_singles` counts planned groups and any
individual compression candidates.

When `dry_run` is true, action counts and APFS savings are estimates. No target
files are replaced. Conditional portable operations are reported as skipped
when their outcome cannot be established without mutation.

APFS estimates savings from replaced and compressed blocks. Portable backends
leave `freed_estimated_bytes` at zero because other filesystem activity can
affect free-space deltas. `volumes` reports nullable before and after free
space in bytes. Top-level free-space fields describe the first requested path.
`physical_reclaimed_bytes` is `null` when the operation cannot establish
attribution, including when snapshots or external clones may retain blocks.
Unavailable allocation is counted in `storage_unknown_files` and omitted from
`allocated_bytes`. Shared logical bytes are nullable and do not measure
exclusive allocation or reclaimed space. See [native filesystems](native-filesystems.md).
`backing_extent_bytes` is nullable and can count shared extents more than once.

## Reason codes

Current reason codes used in `skipped[].reason_code`:

- `shared_outside_paths` — clone blocks are shared with files outside scanned paths.
- `changed_during_run` — file identity/content changed during replacement.
- `open_or_mapped_for_writing` — scan skipped file open/mapped for writing.
- `unreadable_directory` — scan could not read directory.
- `protected_file` — scan skipped hard link/other-user/protective-flags file.
- `unsupported` — operation unsupported for this file/state.
- `io_error` — clone/compress operation failed with an IO error.
- `cooldown` — recent journaled work prevents another compression attempt.
- `payload_budget` — the compression reservation would exceed the run budget.
- `unknown` — unclassified reason.

The schema is additive-first: new fields/codes may be added in future versions; consumers should ignore unknown fields.
