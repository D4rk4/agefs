# AGE2 multiblock image

AGE2 uses a new disposable image. AGE0 and AGE1 are separate experiments.
Never use a production disk. The POSIX adapter accepts regular files only.

## Debian 13 amd64

Download the package artifact from the successful GitHub Actions run. Unpack
it in an empty directory, verify the checksums and install the single package.
Mount an image in a foreground process. The mountpoint must be empty.

    sha256sum -c SHA256SUMS
    sudo apt install ./agefs_*_amd64.deb
    mkfs.agefs demo.agefs 64 zle
    mkdir mnt
    agefs-fuse demo.agefs mnt

From a second terminal in the same directory, try a directory, a file and an
offline scrub.

    mkdir mnt/docs
    printf 'hello\n' > mnt/docs/test
    cat mnt/docs/test
    fusermount3 -u mnt
    fsck.agefs -n demo.agefs

mkfs creates a new sparse file with mode 0600. It refuses to overwrite an
existing path. Size is 1 to 1048576 MiB, default 64. Compression choices are
off, zle and zstd. Root ownership follows the new image. A mount holds a file
lock until exit. Options are --ro and one of --nvme or --smr. The latter
selects a sequential dispatch profile for an ordinary image. It cannot turn a
host-managed sequential zone into overwritable LBAs.

fsck reads both roots, checks every reachable index, inode, directory and
payload, verifies compressed frames and zero tails, and reconstructs physical
allocation. Exit 0 means both roots verified. Exit 4 signals degraded or
unrecoverable data. Exit 8 means an operational error and 16 means usage.
Only explicit --repair can write. Back up the entire unmounted image first.
With exactly one valid generation it duplicates that root in the other slot
with a new sequence, flushes and verifies again. Exit 1 means repaired.
Recovery may discard a newer damaged generation. Header repair cannot restore
lost contents, rebuild missing payloads or repair a damaged block shared by
both generations. Two invalid roots are never reformatted by fsck.

## Storage contract

Little-endian integers and 4096-byte physical blocks. The two superblocks
occupy blocks 0 and 1. Each pointer is a u64 block followed by a 32-byte
BLAKE3 digest. All offsets are in bytes and ranges exclude the upper bound.

| Offset | Value |
| --- | --- |
| 0..8 | AGE2, slot byte, compression policy (0 raw, 1 ZLE, 2 Zstd), BLAKE3 ID 1, revision 0 |
| 8..24 | u64 generation, u64 block count |
| 24..40 | Volume UUID |
| 40..56 | u64 catalog byte count, u64 next-fit cursor |
| 56..128 | AGE1 feature masks, extension pointer and journal sequence |
| 128..168 | First catalog index pointer |
| 168..4064 | Reserved zero bytes |
| 4064..4096 | BLAKE3 of preceding header bytes |

Each index block holds a pointer to the next index or 40 zero bytes and up
to 101 catalog page pointers. Verify full metadata pages including padding.
The length in the header fixes the exact number of index and catalog pages.
The catalog starts with the next inode number and inode count (both u64).
An inode has an immutable u64 ID, four u32 values (mode, uid, gid, link count),
u64 logical length, signed 64-bit mtime and ctime in Unix nanoseconds, and
two u32 counts. Directory entries (target u64, name length u8, raw name)
and file records (logical record u64, physical block u64, stored length u32,
codec u8, digest of exactly the stored bytes) follow each inode. The root is
inode 1. Names exclude slash, NUL, dot and dot-dot. FUSE uses case-sensitive
Unix byte names. See [Windows behavior and gaps](NTFS2000.md).

An AGE2 root with named data sets incompatible bit 2 at offset 72. Its catalog
ends with a nonzero u64 stream count and one entry per stream, each holding
the owner ID and storage ID as u64, byte length as u8 and name bytes. Stream
names additionally exclude colon and backslash. Each storage ID refers to a
regular inode with exactly one stream reference and no directory link. Owners
can be files or directories and cannot be stream storage. Orphaned references,
cycles and duplicates fail validation. Without the bit the original AGE2
catalog is unchanged. The table is private to each snapshot. An older AGE2
reader refuses either authenticated root carrying this bit. No external
journal, shared extents or persistent global feature state are involved.

The allocation bitmap is derived from validated metadata. Claim every
reachable block once per generation and reject duplicate owners or invalid
ranges. Reserve the union of both maps during a transaction. Identical
catalog pages at the same ordinal can be retained across generations.
The directory graph must be rooted and acyclic. Regular files may have
hard links. Missing records read as zeros. Shrinking clears any retained
tail before later growth. Raw records use 4 KiB, compressed volumes use
16 KiB logical records with raw fallback. Individual physical extents are
contiguous. The in-memory metadata and changed records require an allocator.

The writer feeds data and metadata to the bounded planner, drains every run,
flushes, writes the inactive header and flushes again. A successful operation
survives remount if the storage honors flush semantics. A failed operation
may have reached stable media. Remount after I/O errors. Ordinary mount
validates metadata and checks data on read. Run fsck for a full scan.

## Boundaries and verification

The current catalog has a 64 MiB ceiling. Its ordered maps are resident and
serialization and validation traverse the catalog at commit. A 1 TiB sparse
image does not imply 1 TiB of mapped file capacity. The bitmap costs 32 MiB
per TiB per copy. Multiple maps and transaction buffers can coexist. This is
a correctness-first prototype with a single writer. The FUSE adapter uses
serialized callbacks, synchronous positional I/O and two barriers per modifying
request. The queue interface supports parallel drivers, but this adapter merges
and submits runs synchronously. No production IOPS or latency guarantees.
No raw devices, native host-managed SMR layout, symlinks, ACLs, independent
atime, general-purpose xattrs or Windows-compatible root mount yet.

The fault model cuts writes and flushes, loses, tears or reorders pending
commands, checks whole old/new namespaces, and remounts repeatedly. A seeded
512-step workload compares sparse updates, truncates and renames against an
independent in-memory model. Physical power cuts on the Wyse remain a separate
hardware gate.

Run cargo test --offline --locked --release --features volume,host-zstd
and cargo test --offline --locked --manifest-path host/Cargo.toml on a
system with libzstd. The same ci/debian.sh script builds on Debian 13 amd64
in GitHub Actions and GitLab CI. GitHub requires a real /dev/fuse mount.
GitLab can enable it with REQUIRE_FUSE=1 on a suitable runner.
