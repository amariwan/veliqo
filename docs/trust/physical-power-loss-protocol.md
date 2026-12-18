# Physical power-loss verification

Status remains **NOT VERIFIED** until a dedicated disposable machine and storage
device have been tested. Process termination and virtual machine shutdown do
not reproduce loss of power to a storage device.

## Preparation

Use an isolated host, a sacrificial device and a remotely controlled power
switch rated for the equipment. Obtain permission from the lab owner. Keep
the OS, test controller and evidence collector on separate storage. Disconnect
production storage and backups from the test host. Record device serial,
firmware, controller, cache settings, filesystem and mount options, OS,
Veliqo source digest and build options. Confirm the device identity from two
independent inventories before formatting it. Never use a development host.

Create a fresh filesystem on the sacrificial device for each test series.
Populate it with deterministic synthetic files, including duplicate content,
distinct metadata and shared extents where supported. Save the original hashes,
identities and metadata to the external controller. Record the expected
outcomes and random seed before starting. Check that the normal operation and
recovery pass without interruption.

## Lab procedure

The following commands are for the dedicated lab host only. Set `LAB_ROOT`
to the mounted sacrificial filesystem, `STATE_ROOT` to an independent durable
volume, and `BIN` to the recorded release build. Confirm the mount and device
identity before creating the fixture. The external controller must retain
the seed, original hashes, metadata and command output outside the test host.

~~~sh
cargo build -p veliqo-cli --release --locked
shasum -a 256 "$BIN"
df "$LAB_ROOT" "$STATE_ROOT"
mkdir -p "$LAB_ROOT/fixture" "$STATE_ROOT"
python3 - "$LAB_ROOT/fixture" <<'PY'
import hashlib, pathlib, sys
root = pathlib.Path(sys.argv[1])
for i in range(12):
    block = hashlib.sha256(f"vce-power-loss-1313-{i % 3}".encode()).digest()
    (root / f"sample-{i:02}.bin").write_bytes(block * 32768)
PY
find "$LAB_ROOT/fixture" -type f -exec shasum -a 256 {} \; > "$STATE_ROOT/original.sha256"
~~~

Copy the manifest to the external controller before the first mutation.
Record file identities, permissions, extended attributes and filesystem
diagnostics with platform tools. Add distinct metadata and shared extents
using the lab filesystem's native tools and record those commands. Restore
the fixture and journal from a clean lab snapshot for every trial.

Run the uninterrupted APFS control trial using the following commands.

~~~sh
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --dry-run "$LAB_ROOT/fixture"
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --durable --min-size 1 --min-saving 0 "$LAB_ROOT/fixture"
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --recover "$LAB_ROOT/fixture"
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --recover --apply "$LAB_ROOT/fixture"
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --recover "$LAB_ROOT/fixture"
~~~

For Linux, run the sharing control with the command below. The CLI recovery
commands are macOS-only. Use the lab driver to inspect the journal and
filesystem after each cut, then compare the files with the external manifest.
Record the driver and its checks with the trial evidence.

~~~sh
VELIQO_CACHE_DIR="$STATE_ROOT" "$BIN" --partial-dedupe --no-compress --min-size 1 "$LAB_ROOT/fixture"
~~~

Use a lab-only instrumented build with a synchronous controller signal at
each boundary. For APFS, include the journal record sync in
`crates/persistence/src/journal.rs`, the swap and installed-file checks in
`crates/apfs/src/replace.rs`, and recovery settlement in
`crates/apfs/src/recovery.rs`. Include the corresponding native sharing
and sync boundaries for each Linux filesystem. Record the instrumentation
patch and binary hash. The controller schedules cuts from the recorded seed
and timestamps both the signal and measured power loss. A signal alone
does not establish that the cut occurred at the intended boundary.

After each cut, collect read-only diagnostics and verify hashes and metadata
before invoking the recovery procedure. Preserve the journal and filesystem
image on failure. On macOS, capture `--recover --apply` and two subsequent
`--recover` results only after the initial evidence has been saved. On Linux,
record the lab driver's journal inspection and repeated content checks.
Compare the resulting
contents with the external manifest and record the disposition of every
operation. Record which trials actually reached each boundary.

## Trials

Instrument the test build to signal the external controller at journal start,
staging, data synchronization, directory synchronization, installation,
verification and settlement boundaries. Record the instrumentation patch and
its digest. Also sample random delays between boundaries using the recorded
seed. For each boundary and filesystem, restore a fresh synthetic fixture and
perform at least 30 trials. The external controller records the signal,
requested cut time and observed power loss. Cut power to the device and host
using the rated switch. Wait for discharge according to the hardware
manufacturer's instructions before restoring power. Record missed cuts and
inconclusive trials separately.

After each restart, capture the filesystem and kernel diagnostics before
running recovery. Preserve an image or independent copy for investigation
when a check fails. Verify original or certified destination content,
identity and required metadata against the external record. Check retained
recovery material, journal classification and repeated recovery. A manual
decision is acceptable only when evidence is insufficient and recoverable
data remains intact. Fail the series on lost content, unexplained metadata
changes, unsafe cleanup or a false committed result. Repeat with write cache
and barrier configurations supported by the lab.

Publish trial counts, failures, inconclusive trials, exact commands, hardware
and firmware, source digest, controller logs and hashes of evidence. Review
each failure before resuming. Record the actual tested scope and retain
**NOT VERIFIED** for untested devices, configurations and boundaries.
