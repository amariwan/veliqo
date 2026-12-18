#!/usr/bin/env bash
# Run native tests on disposable Btrfs and XFS volumes in a Docker container.
set -euo pipefail

if [[ ${1:-} != --inside ]]; then
    root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
    exec docker run --rm --privileged \
        -e VELIQO_VERIFY_BENCH \
        --mount "type=bind,src=$root,dst=/src,readonly" \
        rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 \
        bash /src/scripts/verify_linux_filesystems.sh --inside
fi

if [[ ! -f /.dockerenv ]]; then
    echo "The native filesystem test must run inside Docker." >&2
    exit 1
fi

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq btrfs-progs xfsprogs util-linux >/dev/null
cd /src
export CARGO_TARGET_DIR=/tmp/veliqo-target
cargo test -p veliqo --test integration_fs --test native_backends --locked --no-run
if [[ ${VELIQO_VERIFY_BENCH:-0} == 1 ]]; then
    cargo build --release --locked -p veliqo --example bench_partial
fi

scratch=$(mktemp -d /tmp/veliqo-native.XXXXXXXX)
mountpoint="$scratch/mount"
mkdir "$mountpoint"
loop=
cleanup() {
    if mountpoint -q "$mountpoint" && ! umount "$mountpoint"; then
        echo "Could not unmount $mountpoint; leaving $scratch intact." >&2
        return 1
    fi
    if [[ -n $loop ]] && ! losetup -d "$loop"; then
        echo "Could not detach $loop; leaving $scratch intact." >&2
        return 1
    fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT

for filesystem in btrfs xfs; do
    image="$scratch/$filesystem.img"
    truncate -s 1G "$image"
    loop=$(losetup --find --show "$image")
    case "$filesystem" in
        btrfs) mkfs.btrfs -q "$loop" ;;
        xfs) mkfs.xfs -f -m reflink=1 "$loop" >/dev/null ;;
    esac
    mount -t "$filesystem" "$loop" "$mountpoint"
    echo "BEGIN native filesystem: $filesystem"
    VELIQO_TEST_ROOT="$mountpoint" VELIQO_TEST_REQUIRE_FS="$filesystem" \
        VELIQO_TEST_REQUIRE_DEDUPE=1 \
        cargo test -p veliqo --test integration_fs --test native_backends --locked
    VELIQO_TEST_ROOT="$mountpoint" VELIQO_TEST_REQUIRE_FS="$filesystem" \
        VELIQO_TEST_REQUIRE_DEDUPE=1 \
        cargo test -p veliqo --no-default-features --test integration_fs --test native_backends --locked
    if [[ $filesystem == btrfs ]]; then
        btrfs subvolume create "$mountpoint/test-subvol"
        dd if=/dev/urandom of="$mountpoint/test-subvol/fixture" bs=1M count=1 status=none
        btrfs filesystem sync "$mountpoint"
        btrfs subvolume snapshot -r "$mountpoint/test-subvol" "$mountpoint/test-snapshot"
        btrfs filesystem sync "$mountpoint"
        VELIQO_TEST_ROOT="$mountpoint" VELIQO_TEST_REQUIRE_FS=btrfs \
            VELIQO_TEST_REQUIRE_BTRFS_DISK_ACCOUNTING=1 \
            VELIQO_TEST_SUBVOL_ROOT="$mountpoint/test-subvol" \
            VELIQO_TEST_SNAPSHOT_ROOT="$mountpoint/test-snapshot" \
            cargo test -p veliqo --test native_backends --locked btrfs_ -- --nocapture
        btrfs subvolume delete "$mountpoint/test-snapshot"
        btrfs subvolume delete "$mountpoint/test-subvol"
    fi
    if [[ ${VELIQO_VERIFY_BENCH:-0} == 1 ]]; then
        VELIQO_BENCH_ROOT="$mountpoint" VELIQO_BENCH_ISOLATED=1 VELIQO_BENCH_MIB=16 \
            "$CARGO_TARGET_DIR/release/examples/bench_partial"
    fi
    umount "$mountpoint"
    losetup -d "$loop"
    loop=
    rm -- "$image"
    echo "PASS native filesystem: $filesystem"
done
