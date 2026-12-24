#!/bin/bash
# Check space reporting on two disposable APFS images. A snapshot is attempted
# only on the first verified image; macOS may require privileges to create it.
set -euo pipefail
[[ $(uname -s) == Darwin ]] || { echo "macOS required" >&2; exit 1; }
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d /tmp/veliqo-space.XXXXXXXX)
attached=()
attaching=""
cleanup() {
    local status=$?
    trap - EXIT
    for mount in "${attached[@]}"; do
        if ! hdiutil detach "$mount" >/dev/null; then
            echo "Could not detach $mount; retained $scratch" >&2
            exit 1
        fi
    done
    if [[ -n $attaching ]]; then
        echo "Attachment uncertain; retained $scratch" >&2
        exit 1
    fi
    rm -rf -- "$scratch"
    exit "$status"
}
trap cleanup EXIT
for n in 1 2; do
    mount_dir="$scratch/mount$n"
    mkdir "$mount_dir"
    hdiutil create -quiet -size 256m -fs APFS -type SPARSE -volname "VeliqoSpace$n" "$scratch/image$n"
    attaching="$mount_dir"
    hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$mount_dir" "$scratch/image$n.sparseimage"
    attached+=("$mount_dir")
    attaching=""
    info=$(diskutil info -plist "$mount_dir")
    fs=$(printf '%s' "$info" | plutil -extract FilesystemType raw -o - -)
    actual=$(printf '%s' "$info" | plutil -extract MountPoint raw -o - -)
    [[ $fs == apfs && $actual == "$(cd "$mount_dir" && pwd -P)" ]] || exit 1
    mkdir "$mount_dir/scan"
done
python3 - "$scratch/mount1/scan/source" "$scratch/mount2/scan/other" <<'PY'
import os, sys
for path in sys.argv[1:]:
    with open(path, "xb") as file:
        file.write(os.urandom(1024 * 1024))
        file.flush()
        os.fsync(file.fileno())
PY
cp -c "$scratch/mount1/scan/source" "$scratch/mount1/external-clone"
python3 - "$scratch/mount1" <<'PY'
import ctypes, os, sys
lib = ctypes.CDLL(None, use_errno=True)
create = lib.fs_snapshot_create
create.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
create.restype = ctypes.c_int
fd = os.open(sys.argv[1], os.O_RDONLY)
try:
    if create(fd, b"veliqo-test", 0) == 0:
        print("APFS snapshot created on disposable image", flush=True)
    else:
        error = ctypes.get_errno()
        print(f"Snapshot unavailable: {os.strerror(error)} (errno {error})", flush=True)
        if os.environ.get("VELIQO_REQUIRE_APFS_SNAPSHOT") == "1":
            sys.exit(1)
finally:
    os.close(fd)
PY
# Change the live file after the snapshot, leaving the external clone intact.
printf 'changed' >> "$scratch/mount1/scan/source"
cd "$repo_dir"
VELIQO_SPACE_TEST_ONE="$scratch/mount1/scan" VELIQO_SPACE_TEST_TWO="$scratch/mount2/scan" \
    cargo test -p veliqo --test space_attribution --locked -- --ignored --nocapture
