#!/usr/bin/env bash
# Run inside a privileged Linux container with the source tree mounted read-only.
set -euo pipefail

if [[ ${VELIQO_DISPOSABLE_CONTAINER:-} != 1 || ! -f /.dockerenv ]]; then
  echo 'Requires an explicitly marked disposable Docker container.' >&2
  exit 2
fi

root=$(mktemp -d /tmp/veliqo-native.XXXXXXXX)
loops=()
mounts=()
cleanup() {
  local i failed=0
  for ((i=${#mounts[@]}-1; i>=0; i--)); do
    umount "${mounts[i]}" || failed=1
  done
  for ((i=${#loops[@]}-1; i>=0; i--)); do
    losetup -d "${loops[i]}" || failed=1
  done
  if ((failed)); then
    echo "Cleanup incomplete; retaining disposable directory: $root" >&2
    return 1
  fi
  rm -rf -- "$root"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

for fs in btrfs xfs; do
  image="$root/$fs.img"
  mountpoint="$root/$fs"
  truncate -s 2G "$image"
  loop=$(losetup --find --show "$image")
  loops+=("$loop")
  case "$fs" in
    btrfs) mkfs.btrfs -q "$loop" ;;
    xfs) mkfs.xfs -q -m reflink=1 "$loop" ;;
  esac
  mkdir "$mountpoint"
  mount -t "$fs" "$loop" "$mountpoint"
  mounts+=("$mountpoint")
  echo "Running native integration tests on disposable $fs"
  VELIQO_TEST_ROOT="$mountpoint" VELIQO_TEST_REQUIRE_FS="$fs" \
    cargo test -p veliqo --test native_backends --locked -- --test-threads=1
done
