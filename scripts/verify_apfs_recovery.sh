#!/bin/bash
# Run recovery tests on a disposable APFS image. This tests process crashes,
# not physical power loss or the durability of a particular storage device.
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "APFS recovery verification requires macOS." >&2
    exit 1
fi

repo_dir=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d /tmp/veliqo-recovery.XXXXXXXX)
mount_dir="$scratch/mount"
attach_attempted=0
attached=0

cleanup() {
    local status=$?
    trap - EXIT
    if (( attached )); then
        if ! hdiutil detach "$mount_dir" >/dev/null; then
            echo "Could not detach the test image; retained $scratch" >&2
            exit 1
        fi
    elif (( attach_attempted )); then
        echo "Image attachment failed; retained $scratch for inspection." >&2
        exit 1
    fi
    rm -rf -- "$scratch"
    exit "$status"
}
trap cleanup EXIT

mkdir "$mount_dir"
hdiutil create -quiet -size 512m -fs APFS -type SPARSE -volname VeliqoRecovery "$scratch/fixture"
attach_attempted=1
hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$mount_dir" "$scratch/fixture.sparseimage"
attached=1

# Refuse to run if the requested mount point is not the APFS volume itself.
mount_dir=$(cd "$mount_dir" && pwd -P)
volume_info=$(diskutil info -plist "$mount_dir")
filesystem=$(printf '%s' "$volume_info" | plutil -extract FilesystemType raw -o - -)
actual_mount=$(printf '%s' "$volume_info" | plutil -extract MountPoint raw -o - -)
if [[ $filesystem != apfs || $actual_mount != "$mount_dir" ]]; then
    echo "Expected an APFS volume mounted at the scratch mount point." >&2
    exit 1
fi

mkdir "$mount_dir/tmp"
cd "$repo_dir"
TMPDIR="$mount_dir/tmp/" cargo test -p veliqo-apfs --lib --test crash_recovery --locked
