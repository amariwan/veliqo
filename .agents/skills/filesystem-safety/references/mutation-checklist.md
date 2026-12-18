# Mutation checklist

Use before changing any path that can modify user data.

## Before the operation

- [ ] The target was opened with a directory descriptor and resolved relative to it.
- [ ] Device, inode, file type and generation were re-read immediately before the mutation.
- [ ] Size, modification time and link count match the plan, or the difference is explained.
- [ ] Extended attributes, ACLs, flags and timestamps that must survive are captured.
- [ ] The APFS clone or compression capability was probed at runtime, not assumed.
- [ ] Shared blocks (`SHARED_OUTSIDE`) were considered; a shared extent is never overwritten in place.
- [ ] Free space for the recovery copy was verified.
- [ ] The temporary file name is unpredictable and owned by Veliqo.

## During the operation

- [ ] No path-based lookup is used after the descriptor is validated.
- [ ] Every error path keeps the original file readable at its ordinary path.
- [ ] Interruption leaves either the old state or a recoverable state.
- [ ] Bounded resources: no unbounded read, buffer or retry loop.

## After the operation

- [ ] Contents were verified (hash or byte comparison) before deleting recovery data.
- [ ] Metadata was restored and re-read.
- [ ] The journal records the final state.
- [ ] Only verified Veliqo-owned temporary files were removed.
- [ ] A failure injection test covers the new branch.

## Red flags

A cached hash, a policy decision or a previous scan never authorizes mutation.
If the state is uncertain, stop and treat the file as unsafe.
