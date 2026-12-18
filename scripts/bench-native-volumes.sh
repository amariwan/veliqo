#!/bin/sh
# Run only on a Linux host with root privileges and loop mount support.
set -eu

if [ "$#" -ne 1 ] || [ ! -x "$1" ] || [ "${1#/}" = "$1" ]; then
    echo "usage: $0 /absolute/path/to/bench_partial" >&2
    exit 2
fi
if [ "$(id -u)" -ne 0 ]; then
    echo "Root privileges are required for disposable loop mounts." >&2
    exit 2
fi
for tool in truncate mkfs.btrfs mkfs.xfs mount umount mountpoint; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done

# The disk image fixture is eight times the requested size. Allow room for
# two copies and filesystem metadata even at the benchmark's maximum size.
mib=${VELIQO_BENCH_MIB:-16}
case $mib in *[!0-9]*|'') echo "Invalid VELIQO_BENCH_MIB" >&2; exit 2 ;; esac
if [ "$mib" -lt 1 ] || [ "$mib" -gt 256 ]; then
    echo "VELIQO_BENCH_MIB must be between 1 and 256." >&2
    exit 2
fi
image_mib=$((mib * 20 + 2048))

root=$(mktemp -d "${TMPDIR:-/tmp}/veliqo-native.XXXXXXXX")
mount_dir=$root/mount
cleanup() {
    if mountpoint -q "$mount_dir"; then
        if ! umount "$mount_dir"; then
            echo "Could not unmount $mount_dir; leaving $root for recovery." >&2
            return 1
        fi
    fi
    rm -rf -- "$root"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$mount_dir"
for filesystem in btrfs xfs; do
    image=$root/$filesystem.img
    truncate -s "${image_mib}M" "$image"
    case $filesystem in
        btrfs) mkfs.btrfs -q -f "$image" ;;
        xfs) mkfs.xfs -q -f -m reflink=1 "$image" ;;
    esac
    mount -o loop "$image" "$mount_dir"
    echo "filesystem=$filesystem" >&2
    VELIQO_BENCH_ROOT=$mount_dir VELIQO_BENCH_ISOLATED=1 "$1"
    umount "$mount_dir"
    rm -- "$image"
done
