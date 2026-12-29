//! Bounded dispatch planning for one CoW phase. All addresses and sizes are
//! in 4 KiB blocks. The caller owns scatter/gather buffers and completion state.
use crate::{Error, Result};

/// Contract for the selected region, obtained from the driver. Conventional
/// regions of a zoned device may be reported as Random.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteModel {
    Random,
    SequentialPreferred,
    SequentialRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Independent commands per hardware queue in this dispatch.
    pub depth: usize,
    /// Maximum transfer size of one command.
    pub blocks: u32,
    /// Maximum input entries in one merged command.
    pub segments: usize,
}

impl Limits {
    pub(crate) fn usable(self) -> bool {
        self.blocks > 0 && self.segments > 0
    }
    pub const WYSE: Self = Self {
        depth: 4,
        blocks: 16,
        segments: 16,
    };
    pub const HIGH_IOPS: Self = Self {
        depth: 32,
        blocks: 32,
        segments: 32,
    };
    pub const SMR: Self = Self {
        depth: 1,
        blocks: 256,
        segments: 256,
    };

    /// Intersect a policy with device limits and current free queue credits.
    pub fn capped(self, driver: Self) -> Self {
        Self {
            depth: self.depth.min(driver.depth),
            blocks: self.blocks.min(driver.blocks),
            segments: self.segments.min(driver.segments),
        }
    }
}

/// One physical fragment. Split oversized records at the block driver boundary.
/// Only independent writes to disjoint fresh extents may share a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub block: u64,
    pub blocks: u32,
    pub flush_after: bool,
}

/// Scatter/gather command covering the next 'segments' consecutive inputs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Run {
    pub block: u64,
    pub blocks: u32,
    pub segments: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[must_use = "Honor the requested flush before issuing subsequent writes"]
pub struct Batch {
    pub consumed: usize,
    pub commands: usize,
    /// Drain all queues for this phase, then issue a durable flush.
    pub flush: bool,
}

impl Write {
    fn follows(&self, tail: &Run, limits: Limits) -> bool {
        tail.block + u64::from(tail.blocks) == self.block
            && tail.segments < limits.segments
            && self.blocks <= limits.blocks - tail.blocks
    }
    fn check(&self, limits: Limits) -> Result<()> {
        if self.blocks == 0
            || self.blocks > limits.blocks
            || self.block.checked_add(self.blocks.into()).is_none()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
/// Return one immediately dispatchable prefix. No sorting, locks, heap or
/// timer. A zero command count means no input or no available queue credits.
/// On error discard the output. The caller coordinates cross-queue barriers.
pub fn plan(input: &[Write], output: &mut [Run], limits: Limits) -> Result<Batch> {
    let capacity = limits.depth.min(output.len());
    let mut batch = Batch::default();
    if capacity == 0 {
        return Ok(batch);
    }
    if !limits.usable() {
        return Err(Error::Invalid);
    }
    for w in input {
        let last = batch.commands.checked_sub(1).map(|i| &mut output[i]);
        let merge = last.filter(|tail| w.follows(tail, limits));
        if merge.is_none() && batch.commands == capacity {
            break;
        }
        w.check(limits)?;
        if let Some(tail) = merge {
            tail.blocks += w.blocks;
            tail.segments += 1;
        } else {
            output[batch.commands] = Run {
                block: w.block,
                blocks: w.blocks,
                segments: 1,
            };
            batch.commands += 1;
        }
        batch.consumed += 1;
        if w.flush_after {
            batch.flush = true;
            break;
        }
    }
    Ok(batch)
}

/// Exclusive cursor for one open sequential-write-required zone. No reset API.
/// Obtain a fresh report after an uncertain completion, reset or remount.
#[derive(Debug)]
pub struct Zone {
    next: Option<u64>,
    end: u64,
    granularity: u32,
}

impl Zone {
    /// Use the device's writable capacity, which can be smaller than zone size.
    pub fn reported(start: u64, capacity: u64, pointer: u64, granularity: u32) -> Result<Self> {
        let end = start.checked_add(capacity).ok_or(Error::Invalid)?;
        if capacity == 0
            || granularity == 0
            || !(start..=end).contains(&pointer)
            || (pointer - start) % u64::from(granularity) != 0
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            next: Some(pointer),
            end,
            granularity,
        })
    }

    pub fn pointer(&self) -> Option<u64> {
        self.next
    }

    /// Dispatch at most one contiguous run. The closure must wait for full
    /// command completion. A failed/partial write invalidates the cursor.
    /// A flush in the returned batch still requires a separate device barrier.
    pub fn append(
        &mut self,
        input: &[Write],
        driver: Limits,
        complete: impl FnOnce(Run) -> Result<()>,
    ) -> Result<Batch> {
        let next = self.next.ok_or(Error::Io)?;
        let Some(first) = input.first() else {
            return Ok(Batch::default());
        };
        if first.block != next {
            return Err(Error::Invalid);
        }
        let space = self.end - next;
        if u64::from(first.blocks) > space {
            return Err(Error::Exhausted);
        }
        let mut limits = Limits::SMR.capped(driver);
        // Cap the run at capacity. Leave a fragment which belongs to the next
        // zone for its own cursor, including when there is a gap after this zone.
        limits.blocks = limits.blocks.min(space.min(u32::MAX as u64) as u32);
        let mut run = [Run::default()];
        let mut batch = plan(input, &mut run, limits)?;
        if batch.commands == 0 {
            return Ok(batch);
        }
        let mut command = run[0];
        // Preserve the longest aligned prefix. A trailing fragment and its
        // barrier stay pending for the next command. Never invent padding.
        while command.blocks % self.granularity != 0 {
            command.segments -= 1;
            command.blocks -= input[command.segments].blocks;
            batch.consumed -= 1;
            batch.flush = false;
        }
        if command.blocks == 0 {
            return Err(Error::Invalid);
        }
        self.next = None;
        complete(command)?;
        self.next = Some(next + u64::from(command.blocks));
        Ok(batch)
    }
}

/// Bump allocation inside a caller-owned, already reserved free extent. Use
/// one per allocation group or stream. Keep reservations separate from the
/// device write pointer. A failed transaction discards the remaining extent
/// until the allocator reconciles the space and (for zones) re-reads the device.
#[derive(Debug)]
pub struct FreshExtent {
    next: u64,
    end: u64,
}
impl FreshExtent {
    pub fn new(start: u64, blocks: u64) -> Result<Self> {
        if blocks == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            next: start,
            end: start.checked_add(blocks).ok_or(Error::Invalid)?,
        })
    }

    pub fn remaining(&self) -> u64 {
        self.end - self.next
    }

    /// Place one nonempty encoded record. Its logical identity stays with
    /// the caller. Publish the new mapping only with the durable CoW root.
    pub fn reserve(&mut self, stored_bytes: usize, flush_after: bool) -> Result<Write> {
        if stored_bytes == 0 || stored_bytes > crate::MAX {
            return Err(Error::Invalid);
        }
        let blocks = stored_bytes.div_ceil(crate::BLOCK) as u32;
        if u64::from(blocks) > self.remaining() {
            return Err(Error::Exhausted);
        }
        let block = self.next;
        self.next += u64::from(blocks);
        Ok(Write {
            block,
            blocks,
            flush_after,
        })
    }
}
