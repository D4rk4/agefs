use agefs::{io::*, Error};

fn write(block: u64) -> Write {
    Write {
        block,
        blocks: 1,
        flush_after: false,
    }
}

#[test]
fn one_queue_of_independent_requests_never_exceeds_credits() {
    let requests: Vec<_> = (0..4096).map(|i| write(3 * i)).collect();
    let mut runs = [Run::default(); 64];
    let mut count = 0;
    for chunk in requests.chunks(32) {
        let b = plan(&requests[count * 32..], &mut runs, Limits::HIGH_IOPS).unwrap();
        assert_eq!((b.consumed, b.commands, b.flush), (32, 32, false));
        for (r, w) in runs.iter().zip(chunk) {
            assert_eq!(r.block, w.block);
            assert_eq!(r.blocks, 1);
        }
        count += 1;
    }
    assert_eq!(count, 128);
    let limited = Limits::HIGH_IOPS.capped(Limits {
        depth: 7,
        ..Limits::HIGH_IOPS
    });
    assert_eq!(plan(&requests, &mut runs, limited).unwrap().commands, 7);
    assert_eq!(
        plan(&requests, &mut runs[..3], limited).unwrap().commands,
        3
    );
    assert_eq!(
        plan(
            &requests,
            &mut runs,
            Limits {
                depth: 0,
                ..limited
            }
        )
        .unwrap(),
        Batch::default()
    );
}

#[test]
fn adjacent_writes_merge_until_a_barrier_or_command_limit() {
    let mut req: Vec<_> = (0..512).map(write).collect();
    let mut runs = [Run::default(); 32];
    for (limits, expected) in [
        (Limits::WYSE, (64, 4)),
        (Limits::HIGH_IOPS, (512, 16)),
        (Limits::SMR, (256, 1)),
    ] {
        let batch = plan(&req, &mut runs, limits).unwrap();
        assert_eq!((batch.consumed, batch.commands), expected);
        assert!(runs[..batch.commands]
            .iter()
            .all(|r| r.blocks == limits.blocks));
    }
    req[36].flush_after = true;
    let b = plan(&req, &mut runs, Limits::HIGH_IOPS).unwrap();
    assert_eq!(
        b,
        Batch {
            consumed: 37,
            commands: 2,
            flush: true
        }
    );
    assert_eq!(
        runs[1],
        Run {
            block: 32,
            blocks: 5,
            segments: 5
        }
    );
    let b = plan(&req, &mut runs, Limits::SMR).unwrap();
    assert_eq!(
        b,
        Batch {
            consumed: 37,
            commands: 1,
            flush: true
        }
    );
    let capped = Limits::SMR.capped(Limits {
        segments: 3,
        ..Limits::SMR
    });
    assert_eq!(plan(&req, &mut runs, capped).unwrap().consumed, 3);
}

#[test]
fn invalid_fragments_and_zone_reports() {
    let mut runs = [Run::default(); 1];
    for w in [
        write(u64::MAX),
        Write {
            blocks: 0,
            ..write(5)
        },
        Write {
            blocks: 17,
            ..write(5)
        },
    ] {
        assert_eq!(plan(&[w], &mut runs, Limits::WYSE), Err(Error::Invalid));
    }
    for (start, capacity, pointer, granularity) in [
        (0, 0, 0, 1),
        (u64::MAX, 1, 0, 1),
        (5, 8, 4, 1),
        (5, 8, 14, 1),
        (5, 8, 7, 0),
        (5, 8, 6, 2),
    ] {
        assert!(Zone::reported(start, capacity, pointer, granularity).is_err());
    }
}

#[test]
fn zone_boundaries_pointer_and_completion() {
    let mut z = Zone::reported(1024, 10, 1032, 2).unwrap();
    for req in [write(1031), write(1033), write(1032)] {
        assert_eq!(
            z.append(&[req], Limits::SMR, |_| panic!()),
            Err(Error::Invalid)
        );
    }
    assert_eq!(z.pointer(), Some(1032));
    let req = [
        write(1032),
        write(1033),
        Write {
            blocks: 16,
            ..write(2048)
        },
    ];
    let b = z
        .append(&req, Limits::SMR, |r| {
            assert_eq!(
                r,
                Run {
                    block: 1032,
                    blocks: 2,
                    segments: 2
                }
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        b,
        Batch {
            consumed: 2,
            commands: 1,
            flush: false
        }
    );
    assert_eq!(z.pointer(), Some(1034));
    assert_eq!(
        z.append(&[write(1034)], Limits::SMR, |_| panic!()),
        Err(Error::Exhausted)
    );
}

#[test]
fn uncertain_write_requires_new_zone_report() {
    let mut zone = Zone::reported(0, 512, 0, 1).unwrap();
    let input = [write(0), write(1)];
    assert_eq!(
        zone.append(&input, Limits::SMR, |_| Err(Error::Io)),
        Err(Error::Io)
    );
    assert_eq!(zone.pointer(), None);
    assert_eq!(
        zone.append(&input, Limits::SMR, |_| panic!()),
        Err(Error::Io)
    );
    let mut zone = Zone::reported(0, 512, 1, 1).unwrap();
    assert_eq!(
        zone.append(&input, Limits::SMR, |_| panic!()),
        Err(Error::Invalid)
    );
    assert_eq!(
        zone.append(&input[1..], Limits::SMR, |_| Ok(()))
            .unwrap()
            .consumed,
        1
    );
}

#[test]
fn ordered_submission_with_mixed_record_sizes_and_barriers() {
    let mut next = 201;
    let req: Vec<_> = (0..4096)
        .map(|i| {
            let blocks = (i * 17 % 16 + 1) as u32;
            let w = Write {
                block: next,
                blocks,
                flush_after: i % 53 == 0,
            };
            next += u64::from(blocks);
            w
        })
        .collect();
    let mut z = Zone::reported(200, next - 200, 201, 1).unwrap();
    let mut consumed = 0;
    let mut barriers = 0;
    while consumed < req.len() {
        let b = z
            .append(&req[consumed..], Limits::SMR, |r| {
                assert_eq!(r.block, req[consumed].block);
                assert!(r.blocks <= 256);
                let parts = &req[consumed..consumed + r.segments];
                assert_eq!(r.blocks, parts.iter().map(|w| w.blocks).sum::<u32>());
                assert!(!parts[..r.segments - 1].iter().any(|w| w.flush_after));
                Ok(())
            })
            .unwrap();
        assert!(b.consumed > 0);
        consumed += b.consumed;
        assert_eq!(b.flush, req[consumed - 1].flush_after);
        barriers += usize::from(b.flush);
    }
    assert_eq!(barriers, req.iter().filter(|w| w.flush_after).count());
    assert_eq!(z.pointer(), Some(next));
}

#[test]
fn scattered_logical_writes_pack_into_fresh_sequential_runs() {
    // All logical addresses occur once, in a non-contiguous order.
    let mut extent = FreshExtent::new(8192, 4096).unwrap();
    let mut zone = Zone::reported(8192, 4096, 8192, 1).unwrap();
    let mut mapping = vec![0; 4096];
    let mut writes = Vec::new();
    for i in 0..4096 {
        let logical = (i * 2053) % 4096;
        let w = extent.reserve(4096, i == 4095).unwrap();
        mapping[logical] = w.block;
        writes.push(w);
    }
    assert_eq!(extent.remaining(), 0);
    assert_eq!(extent.reserve(1, false), Err(Error::Exhausted));
    assert_eq!(zone.pointer(), Some(8192));
    let mut commands = 0;
    let mut input = &writes[..];
    while !input.is_empty() {
        let b = zone
            .append(input, Limits::SMR, |run| {
                assert_eq!(run.block, 8192 + commands * 256);
                assert_eq!(run.blocks, 256);
                Ok(())
            })
            .unwrap();
        commands += 1;
        input = &input[b.consumed..];
        assert_eq!(b.flush, input.is_empty());
    }
    assert_eq!(commands, 16);
    assert_eq!(zone.pointer(), Some(12288));
    for i in 0..4096 {
        assert_eq!(mapping[(i * 2053) % 4096], 8192 + i as u64);
    }
}

#[test]
fn reservations_round_up_and_never_partially_allocate() {
    assert!(FreshExtent::new(u64::MAX, 1).is_err());
    let mut e = FreshExtent::new(100, 3).unwrap();
    for bad in [0, agefs::MAX + 1, usize::MAX] {
        assert_eq!(e.reserve(bad, false), Err(Error::Invalid));
    }
    assert_eq!(
        e.reserve(4097, false).unwrap(),
        Write {
            block: 100,
            blocks: 2,
            flush_after: false
        }
    );
    assert_eq!(e.reserve(4097, false), Err(Error::Exhausted));
    assert_eq!(e.remaining(), 1);
    assert_eq!(e.reserve(1, true).unwrap().block, 102);
}

#[test]
fn zone_granularity_cannot_advance_a_pending_barrier() {
    let mut z = Zone::reported(0, 8, 0, 2).unwrap();
    let req = [
        write(0),
        write(1),
        Write {
            flush_after: true,
            ..write(2)
        },
        write(3),
    ];
    let batch = z
        .append(&req, Limits::SMR, |r| {
            assert_eq!(
                r,
                Run {
                    block: 0,
                    blocks: 2,
                    segments: 2
                }
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        batch,
        Batch {
            consumed: 2,
            commands: 1,
            flush: false
        }
    );
    // The allocator must resolve the unaligned request before its barrier.
    assert_eq!(
        z.append(&req[2..], Limits::SMR, |_| panic!()),
        Err(Error::Invalid)
    );
    assert_eq!(z.pointer(), Some(2));
}
#[test]
fn empty_and_backpressured_queues() {
    let mut z = Zone::reported(1, 1, 1, 1).unwrap();
    let zero = Limits {
        depth: 0,
        ..Limits::SMR
    };
    assert_eq!(
        z.append(&[], Limits::SMR, |_| panic!()),
        Ok(Batch::default())
    );
    assert_eq!(
        z.append(&[write(1)], zero, |_| panic!()),
        Ok(Batch::default())
    );
    for invalid in [
        Limits {
            segments: 0,
            ..Limits::SMR
        },
        Limits {
            blocks: 0,
            ..Limits::WYSE
        },
    ] {
        assert_eq!(
            plan(&[write(2)], &mut [Run::default()], invalid),
            Err(Error::Invalid)
        );
    }
    assert!(FreshExtent::new(1, 0).is_err());
}

#[test]
fn sequential_driver_lifecycle() {
    fn done(run: Run) -> agefs::Result<()> {
        if run.block == 2 {
            Err(Error::Io)
        } else {
            Ok(())
        }
    }
    let mut z = Zone::reported(0, 4, 0, 2).unwrap();
    let mut send = |req: &[Write], driver: Limits| z.append(req, driver, done);
    let limits = Limits::SMR;
    assert_eq!(send(&[], limits), Ok(Batch::default()));
    assert_eq!(send(&[write(2)], limits), Err(Error::Invalid));
    assert_eq!(
        send(
            &[Write {
                blocks: 5,
                ..write(0)
            }],
            limits
        ),
        Err(Error::Exhausted)
    );
    assert_eq!(
        send(&[write(0)], Limits { depth: 0, ..limits }),
        Ok(Batch::default())
    );
    assert_eq!(send(&[write(0)], limits), Err(Error::Invalid));
    assert_eq!(
        send(&[write(0), write(1), write(2)], limits)
            .unwrap()
            .consumed,
        2
    );
    assert_eq!(send(&[write(2), write(3)], limits), Err(Error::Io));
    assert_eq!(send(&[write(2)], limits), Err(Error::Io));
}
