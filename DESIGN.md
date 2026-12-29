# AgeFS v0 design record

Minimum x86-64 machine: Dell Wyse 3040, Atom x5-Z8350, 2 GiB and eMMC.
Optimize for latency, bounded RAM and physical bytes written. All numbers below
are starting budgets. The current lab implements [AGE1](FORMAT.md), record
codecs, BLAKE3 integrity, UTF-16 ordering, a reduced open-sharing predicate and
a separate [I/O planner](IO.md). RAID is permanently outside AgeFS. Persistent
deduplication, ARC and a separate journal are deferred beyond v1.

## Implemented record experiment

AGE1 has two fixed banks and a pair of checksummed headers. Recovery and
feature negotiation are specified in [the format contract](FORMAT.md).
The default path verifies stored data before decoding and uses no journal.
The legacy AGE0 images require the old reader.

ZLE is an independent byte RLE. Each control byte encodes 1..128 bytes as
(low 7 bits)+1. High bit means zeros, otherwise literals follow. No OpenZFS
wire compatibility. Zstd is a single independent level 1 frame per record.
Bound output to logical length, no external dictionary. Raw bytes are borrowed.
Never compress metadata. Require at least one full block saved. An all-zero
record under compression costs no payload. Logical holes, preallocated ranges
and allocated zero data must remain distinguishable in future extent metadata.

## Proposed volume

* QNX6 idea: switch between two validated roots. Store UUID, incompatible feature
  bits, generation, volume geometry and checksummed root pointers in each.
  Reject unknown required features. Keep boot files readable by the boot decoder.
* XFS idea: allocation groups of 128 MiB, each with a 4 KiB bitmap and in-memory
  free count and next-fit hint. Prefer contiguous runs. A 16 GiB device needs
  512 KiB for one bitmap set. Update touched groups only. Start with one publisher.
* ZFS ideas: a parent stores physical address, stored size, logical size, codec
  and BLAKE3 digest of each child. Verify before parsing. No pool, persistent
  snapshots or global reference counts in v1.
* NTFS ideas: stable (index, incarnation) IDs, multiple directory entries per
  object, short resident attributes, named streams and indexed directories.
  Start with four inline extents, spill to one shared implementation of a
  checksummed 4 KiB CoW B+ tree. Separate object, name and extent key spaces.
  Store small data inline only when the whole value fits in 256 bytes.
* Commit changed leaves before parents. Reserve space for worst-case tree splits,
  allocator updates and emergency deletes before mutation. Keep allocator data
  in pre-reserved alternating bitmap pages per group with generation-specific
  selectors. Exclude all blocks reachable from either durable root or a pinned
  reader. Retire extents in generation batches. Reclaim only after the older
  root is replaced durably and readers drain. Never issue early discard.
  Refuse RW on ambiguous allocator state. Offline checker walks both roots.
* Serialize root publication. Prepare disjoint writes, encoding and hashing on
  independent queues. Explicit sync bypasses batching and waits for durable
  completion. See [the device profiles](IO.md) for ordering and SMR limits.

## Wyse policy and performance gates

Start with 8 MiB total cache including at most 2 MiB dirty. Reuse buffers from
a bounded pool outside the kernel stack. One 16 KiB record needs 12 KiB encode
scratch plus a 4 KiB header, excluding input and codec internals. No mandatory
SIMD or AVX. UEFI uses portable BLAKE3. Account for the hasher stack and
measure the complete call chain before integration. Cache limits are targets.

| Workload | Record | Default |
|---|---:|---|
| DB, WAL, mapped writes, random updates | 4 KiB | raw |
| Sequential ordinary files | 16 KiB | raw, ZLE opt-in |
| Read-mostly application images | 16 KiB | optional offline Zstd |
| Large server archives | 64 KiB | optional Zstd |

Keep one codec attempt per record. Inherit policy at creation and allow per-stream
overrides. Changing policy affects future writes only. Avoid synchronous full-file
recompression. No Zstd volumes on Wyse until a bounded decoder exists and peak
memory is measured. For hot partial writes split compressed runs on rewrite.
A 4 KiB update inside a 64 KiB record can otherwise force 16x logical rewrite.

Measure on real Wyse eMMC with disposable images at 25/80/95 percent full.
Replay small executable loads, directory walks, 4 KiB random overwrites,
8 KiB DB pages, flush per WAL append and sequential copies. Report p50/p99,
resident bytes, CPU, payload versus device writes including bitmap and root
writes, and cold boot. Compare raw, ZLE, Zstd and AgeNTOS XFS with equal
durability. Reject defaults that regress sync p99 or exceed RAM budget.
Host microbenchmarks alone cannot choose the fastest device policy.

## Windows application contract

Application compatibility belongs jointly to AgeNTOS, its object manager and
the volume. No claim of NTFS on-disk compatibility or Windows binary execution.

| Persist in AgeFS | Implement in AgeNTOS |
|---|---|
| Exact UTF-16 components, versioned upcase table, directory case flag | DOS paths, drive CWDs, Win32 trimming and NT native paths |
| Stable unique 8.3 alias per link, indexed with long names | Win16 OEM/ANSI translation, wildcard and enumeration rules |
| File ID, link count, attributes, four 100 ns NT timestamps | Handle lifetime, share checks both ways, delete pending, locks |
| Per-stream EOF, allocation size, valid data length, sparse ranges | Zero uninitialized reads, mapped I/O coherency and flush ordering |
| Self-relative security descriptors, EAs, reparse tag and payload | ACL evaluation and inheritance, traversal limits, oplocks and SMB leases |

No Unicode normalization. Never derive aliases at enumeration time. Resolve
collisions under the volume comparison table. Rename/replace, alias updates,
link counts and orphan tracking commit together. Recover unlinked open objects
after reboot. Deny unsupported security operations rather than grant access.
Advertise only implemented filesystem capabilities. Per-stream share semantics,
delete across streams and mapped sections need Windows differential tests.
Defer USN journal, VSS provider, EFS, TxF and persistent snapshots.

## Delivery order

1. AGE1 lab (current). Validate digests, feature gates, barriers, I/O planning
   and recovery.
2. Multi-object image, bitmap allocator, deferred free, mkfs and read-only
   verifier. Simulate lost/reordered writes, torn sectors, ENOSPC, digest damage
   and repeated recovery. Require acknowledged state and no double allocations.
3. Rust VFS adapter, directories, aliases, streams, hard links and atomic replace.
   Test legacy installers, DOS collisions, Unicode, sparse files and stale IDs.
4. Boot on Wyse using a disposable partition. Validate flush and cache behavior
   before accepting rootfs use. Gate server use on locking, ACL, mapped files,
   WAL durability and recovery tests.

## References

[QNX Power-Safe](https://www.qnx.com/developers/docs/8.0/com.qnx.doc.neutrino.sys_arch/topic/fsys_COW_filesystem.html)
[OpenZFS compression](https://openzfs.github.io/openzfs-docs/Basic%20Concepts/Data%20Storage/Compression.html)
[Windows hard links](https://learn.microsoft.com/en-us/windows/win32/fileio/hard-links-and-junctions)
[XFS overview](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/8/html/managing_file_systems/overview-of-available-file-systems_managing-file-systems)
