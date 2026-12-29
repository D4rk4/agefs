# I/O on small flash, high-IOPS devices and SMR

## Implemented primitives

[io.rs](src/io.rs) works on caller-provided slices without a heap, global
queue, sorting or a wait timer. The caller supplies independent fragments
for one phase of one transaction. All counts use 4 KiB blocks. Choose the
profile per region and cap it by the driver's transfer, scatter/gather and
currently available command credits. These are starting ceilings.

| Profile | Commands per dispatch per queue | Maximum merged transfer | Input segments per command |
| --- | ---: | ---: | ---: |
| Wyse eMMC | 4 | 64 KiB | 16 |
| High IOPS | 32 | 128 KiB | 32 |
| SMR sequential stream | 1 | 1 MiB | 256 |

Small operations can dispatch immediately. A 1 MiB ceiling never requires a
1 MiB copy buffer. Use scatter/gather and split records at driver limits. Cap
the total bytes in flight separately across queues. Keep metadata and durable
flush credits available under memory pressure.

1. Reserve space outside all pinned roots. Give FreshExtent exclusive ownership
   of this reservation. Encode each record, skip holes and round the stored
   bytes up to whole blocks. Track logical ownership in the pending mapping
   tree. Zero any sector padding in the adapter.
2. Call plan on the remaining fragments. Only adjacent physical ranges merge.
   Each Run consumes the next indicated number of segments. Submit precisely
   Batch.commands and advance by Batch.consumed. An empty batch with work
   pending means wait for credits or provide output space.
3. At a flush boundary stop every queue for that phase, await completion and
   perform a durable device flush. Issue no later phase across this barrier.
   Publish the root only after all referenced records are stable. Flush the
   root before reporting a successful sync to an application.
4. For a sequential zone use Zone::reported and Zone::append. Start at the
   exact reported pointer. Honor capacity, granularity and command length.
   A callback succeeds only on full command completion. A failed or partial
   command poisons the cursor. Discard state after a failed flush. Re-report
   the zone and reconcile reservations before resuming. Never infer the
   durable pointer from the end of a reservation.

The checkpoint lab remains a separate synchronous one-record path. It checks
Device::write_model for the entire 34-block region. Every driver must report
this explicitly. Only a wholly overwritable region may accept the fixed layout.

## Planned integration

### High IOPS and latency

Shard reservations by allocation group and dispatch by CPU or hardware queue.
Allow independent hashing, compression, verified reads and data submission.
Readers pin immutable generations. Only root publication and conflicting
metadata changes need serialization. Drain a transaction group across queues
before switching the root. A failed child aborts publication. A barrier closes
the current group immediately, with no timer on the sync path.

Keep foreground reads and sync writes ahead of background cleaning and bulk
compression. Give background work a small bounded share to ensure progress.
Reduce outstanding bulk writes when foreground p99 latency rises. Apply
backpressure to producers before exhausting the dirty budget. Under CPU
pressure, new compression attempts may be skipped. Integrity checks and
durability barriers remain mandatory. Use per-queue counters and a bounded
cache with replaceable eviction policy. An ARC implementation can follow later.

### SMR

| Device model | Placement and recovery policy |
| --- | --- |
| Drive-managed | Exposes a normal LBA space. Allow an explicit sequential preference. Allocate long fresh runs and group small metadata updates. The internal media cache and zone boundaries may be invisible. |
| Host-aware | Use reported sequential-preferred zones as append streams where possible. Keep frequently rewritten metadata in conventional regions. Reconcile write pointers with reports. |
| Host-managed | Treat sequential-required zones as append only. The fixed AGE1 writer rejects these regions. A future native layout requires its incompatible flag, a zone-aware allocator and recovery. |

For zoned volumes, query the writable capacity, granularity, open and active
zone limits. Never assume that zone size equals capacity or that every disk
has conventional zones. Maintain one ordered writer per sequential zone.
Separate short-lived metadata and hot data from long-lived bulk extents as
the open-zone budget permits. Reserve space for relocation before accepting
foreground allocations. Apply backpressure before cleaning loses forward
progress. Keep live extents in place until their copies and replacement root
are durable. Verify that neither recovery root nor any reader points into a
victim before resetting it. The lab exposes no reset operation.

Future native checkpoints can use two independent append-only metadata zones
with generation-stamped roots. To recycle, first publish and flush a complete
new recovery point outside the victim and verify reachability. Recovery scans
only valid records up to the device-reported pointer. In-place bitmap selectors
from the conventional volume design need CoW append equivalents here. These
are design requirements, not implemented native HM-SMR support.

## Evidence and hardware gates

The [planner tests](tests/io.rs) place 4096 permuted 4 KiB logical updates into
one 16 MiB free extent. With the SMR limits, no intermediate barriers and a
single available zone, this yields 16 ordered commands of 1 MiB. A separate
test dispatches 4096 scattered physical requests in 128 groups of 32. Neither
test measures throughput. Device limits, free-space fragmentation and explicit
syncs reduce merging. Never advertise identical IOPS across media.

Before choosing defaults on hardware, measure on disposable volumes at 25,
80 and 95 percent occupancy. Include cold boot, 4 KiB mixed random I/O at
queue depths 1, 4, 32 and 128, 8 KiB database updates, WAL flushes, and long
sequential transfers concurrent with interactive reads. Continue SMR writes
past the media cache into steady-state cleaning. Track p50/p99/p99.9 latency,
IOPS, sustained MiB/s, CPU, peak RAM, merged sizes, stalls and physical bytes
submitted per logical byte. Test power loss during relocation and recovery.
Use equal flush guarantees for comparisons. Exclude drive-managed SMR from
latency-sensitive database recommendations until steady-state results justify it.

[Linux multi-queue I/O](https://docs.kernel.org/block/blk-mq.html) ·
[SMR device models](https://zonedstorage.io/docs/getting-started/smr-disk) ·
[Zone write constraints](https://docs.kernel.org/filesystems/zonefs.html)
