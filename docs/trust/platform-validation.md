# Platform validation

| Capability | Validation required |
| --- | --- |
| macOS APFS | Native APFS integration and fault tests; Apple Silicon is the primary target |
| Linux reflink | Native Btrfs or XFS compare and share tests on a mounted test volume |
| Windows NTFS | Native capability tests; existing file mutation is disabled |
| Windows ReFS | Not release-supported until scratch tests pass on a dedicated native runner |
| Other filesystems | Read only or unsupported mutation |

Cross compilation and portable unit tests do not establish native filesystem
behavior. Run native checks only on synthetic data. The CI native APFS
capture checks the temporary volume type; filesystem-specific tests remain
responsible for validating the volume they actually use.
