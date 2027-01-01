# Platform validation

Qualification tiers for a release candidate. A capability probe that
passes is not production support: tiers describe what shipped code may
do, not what a test once observed.

| Tier | Scope |
| --- | --- |
| Supported | macOS APFS (primary target): native deduplication and compression after per-file identity, safety and capability checks |
| Experimental | Linux Btrfs/XFS kernel compare-and-share: native tests pass on disposable volumes, but production mutation stays disabled in release builds (debug validation hook only) |
| Read-only / trials | Windows NTFS/ReFS scratch trials and staging; discovery, capability reporting and accounting on all other filesystems. Existing-file mutation is disabled |
| Unsupported | ReFS mutation (no dedicated native runner; not release-supported), ext4/tmpfs/f2fs/bcachefs/fuse/nfs/overlayfs/ZFS mutation, and any operation without native evidence |

| Capability | Validation required |
| --- | --- |
| macOS APFS | Native APFS integration and fault tests; Apple Silicon is the primary target |
| Linux reflink | Native Btrfs or XFS compare and share tests on a mounted test volume |
| Windows NTFS | Native capability tests; existing file mutation is disabled |
| Windows ReFS | Not release-supported until scratch tests pass on a dedicated native runner |
| Other filesystems | Read only or unsupported mutation |

An APFS-focused candidate is not blocked by unavailable ReFS
infrastructure; ReFS remains Unsupported until a dedicated runner
exists. Missing native evidence is recorded as missing, never as
passed.

Cross compilation and portable unit tests do not establish native filesystem
behavior. Run native checks only on synthetic data. The CI native APFS
capture checks the temporary volume type; filesystem-specific tests remain
responsible for validating the volume they actually use.
