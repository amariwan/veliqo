#!/bin/bash
# Measure native access and observed free-space change on a disposable APFS image.
set -euo pipefail

repo_dir="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_dir"
bench_dir="$(mktemp -d "${TMPDIR:-/tmp}/veliqo-volume.XXXXXXXX")"
mount_dir="$bench_dir/mount"
attach_attempted=0
attached=0

cleanup() {
    local status=$?
    if (( attached )); then
        if ! hdiutil detach "$mount_dir" >/dev/null; then
            echo "Could not detach the test image; retained $bench_dir" >&2
            return 1
        fi
    elif (( attach_attempted )); then
        echo "Image attachment failed; retained $bench_dir for inspection" >&2
        return 1
    fi
    rm -rf -- "$bench_dir"
    return "$status"
}
trap cleanup EXIT

mkdir "$mount_dir" "$bench_dir/home"
hdiutil create -quiet -size 256m -fs APFS -type SPARSE -volname VeliqoBench "$bench_dir/fixture"
attach_attempted=1
hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$mount_dir" "$bench_dir/fixture.sparseimage"
attached=1
mkdir "$mount_dir/fixture"

# Keep the benchmark journal and Cargo configuration in their intended locations.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
rustup_home="${RUSTUP_HOME:-$HOME/.rustup}"
HOME="$bench_dir/home" CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" \
    cargo run --release -p veliqo --example bench_native_access --locked -- "$mount_dir/fixture"
