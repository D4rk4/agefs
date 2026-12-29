# AGE1 record and extension contract

This is a disposable single-record experiment. The future volume will need
its own geometry, identity and allocation trees. These feature masks and
digest rules are intended to carry over. Previous AGE0 images used CRC32C.
The AGE1 reader rejects them. For an old test image, extract the logical bytes
with [the AGE0 reader](https://github.com/D4rk4/agefs/tree/8c7ae03b2c7f52649132148bc2de6284b96d60ae)
and write a new blank region. There is no in-place upgrade.

## Layout

Use an exclusive region of 34 overwritable 4096-byte blocks. Slots 0 and 1
hold the two headers. Slot i owns 16 payload blocks beginning at 2 + 16*i.
All integers are little endian. Digest bytes use the standard BLAKE3 output
order. Intervals below are half-open.

| Bytes | Field | AGE1 writer |
| --- | --- | --- |
| 0..4 | Magic | ASCII AGE1 |
| 4 | Codec | raw 0, hole 1, ZLE 2, Zstd 3 |
| 5 | Physical header slot | 0 or 1 |
| 6 | Payload digest algorithm | 1 for BLAKE3-256 |
| 7 | Required layout revision | 0 |
| 8..16 | Generation | 1 through u64::MAX, never wrap |
| 16..20 | Logical length | 4096 through 65536, multiple of 4096 |
| 20..24 | Stored length k | raw equals logical, hole 0, compression saves at least one block |
| 24..56 | Payload digest | BLAKE3 of exactly k stored bytes |
| 56..64 | Compatible hints | preserve verbatim |
| 64..72 | Read-only compatibility mask | 0 |
| 72..80 | Incompatible mask | 0 |
| 80..88 | Future extension directory block | 0 |
| 88..120 | Future extension directory digest | all zero |
| 120..128 | Last journal sequence reflected in this root | 0 |
| 128..160 | Bootstrap digest | BLAKE3-256 of bytes 0..128 |
| 160..4096 | Unused padding | zero, ignored on read, never interpreted |

The bootstrap algorithm and prefix length are fixed, including for future
payload algorithms. Verify them before interpreting offsets or flags. The
payload digest excludes sector padding. A hole hashes the empty byte string.
Its logical size and codec are bound by the header. Check compressed bytes
before decoding. Discard output buffers on any error.

Each 32-byte payload digest costs 0.78125% of a 4 KiB record or 0.1953125%
of a 16 KiB record, excluding other metadata. Neither digest adds an I/O
to this lab. The two fixed banks do not reclaim space after compression.

Unkeyed hashes detect corruption. Anyone who can replace both data and root
can also recompute them. Authenticating a boot image would require an external
trusted root. No automatic repair or rollback protection is implied.

## Commit and mount

1. Encode once and hash the final bytes. Write the inactive bank and drain it
   to stable media. Never overwrite the active bank.
2. Write the inactive header and flush again. Publish the new generation and
   acknowledge only after success. Drop the handle on I/O failure and remount.
3. At mount verify both headers and try valid generations newest first. A torn
   header or bad payload may recover the prior generation. An unacknowledged
   write can survive. An I/O error, missing codec, unknown digest, unknown
   revision or required feature stops mount. Do not retry those as corruption.
4. Unknown RO bits or an extension pointer prevent a write even when recovering
   an older payload. The current reader never follows the extension pointer.
   A sequential-write-required region is read-only for this fixed layout.

## Reserved features

| Mask | Bit | Meaning for future writers | Current reader |
| --- | ---: | --- | --- |
| compatible | any | Self-contained disposable hints | Preserve on commit |
| ro_compatible | 0 | Shared physical extents and reference counts | Read only |
| ro_compatible | 1 | Persistent dedup index | Read only |
| ro_compatible | other | Extra maintenance required on mutation | Read only |
| incompatible | 0 | Separate intent journal with replay rules | Reject |
| incompatible | 1 | Native append-only zoned layout | Reject |
| incompatible | other | Unknown read or recovery semantics | Reject |

No extension is enabled by the current writer. A nonzero journal sequence also
blocks mount. Future upgrades must publish the required guard to **both**
recoverable roots before using dependent state. Disable only after draining
that state, checkpointing and verifying both roots. A torn upgrade must leave
either a self-contained previous state or a protected upgraded one.

The planned extension directory is a CoW block with typed, length-bounded,
versioned entries. Each out-of-line child has its own block address, length,
generation and digest. Validate bounds against volume geometry before I/O.
Changes to the directory participate in the same root switch as the data.

### Deduplication

Keep physical addresses directly readable. The optional index maps a digest
of logical bytes and their length to candidate extents. Verify contents before
sharing. Identical logical bytes may use different codecs. Maintain reference
counts with the mapping update and defer reclamation past all live roots and
readers. Enable both RO bits for shared indexed writes. A later addressing
scheme requiring index lookup to read needs its own incompatible bit.
With this option off, store no content hash, index or count per private extent.

### Journal

Reserve an optional redo log for measured sync-write bottlenecks. This is
independent of Windows USN change tracking. Its descriptor will carry a log
identity, geometry, epoch and required recovery version. Replay only complete
durable records after the checkpoint sequence, in order and idempotently.
An unavailable required journal stops mount. Reclaim entries only after the
appropriate checkpoint is durable and no recovery root depends on them.
The current path uses two barriers and allocates no journal space.

### Caching and acceleration

ARC is a replaceable RAM eviction policy. Key cached immutable blocks by
volume identity, physical address and expected digest. Pin readers, account
ghost entries against the RAM limit and invalidate on block reuse. No on-disk
ARC fields are needed. Persistent secondary caches would be a separate design.
RAID is outside the filesystem scope permanently.

The default implementation uses the [upstream portable source](vendor/blake3/README.md).
The optional host-blake3 feature selects system libblake3 1.x outside firmware.
CPU SIMD and dedicated offload are distinct. A driver may implement
Device::offload_blake3 for payloads of at least 4096 stored bytes. Validate the
engine against the portable backend at initialization. Respect DMA ownership,
cache coherency and the lifetime of the borrowed slice. Busy or absent engines
return Ok(None) for local fallback. Errors abort the operation. Small inputs and
headers always stay local. No hardware engine is required to read a disk.
