use super::*;
fn state() -> State {
    let mut root = Node::new(ROOT, DIRECTORY | 0o700, 0, 0, 0);
    root.names.insert(b"one".to_vec(), 2);
    let mut f = Node::new(2, REGULAR | 0o644, 42, 1, 1);
    f.attr.size = 4096;
    f.records.insert(
        0,
        Record {
            ptr: Pointer {
                block: 4,
                digest: [42; 32],
            },
            stored: 4096,
            codec: Codec::Raw,
        },
    );
    State {
        streams: BTreeMap::new(),
        next: 3,
        nodes: BTreeMap::from([(1, Arc::new(root)), (2, Arc::new(f))]),
    }
}
fn check(s: &State) -> Result<()> {
    s.validate(
        Geometry {
            blocks: 64,
            uuid: [8; 16],
            policy: Policy::Off,
            compatible: 0,
            ro: 0,
        },
        &mut Map::new(64)?,
    )
}
#[test]
fn graph_and_extent_invariants() {
    assert!(check(&state()).is_ok());
    let bad = |edit: fn(&mut State)| {
        let mut s = state();
        edit(&mut s);
        assert_eq!(check(&s), Err(Error::Corrupt));
    };
    bad(|s| s.next = 2);
    bad(|s| s.edit(1).unwrap().attr.links = 1);
    bad(|s| s.edit(1).unwrap().attr.size = 1);
    bad(|s| s.edit(1).unwrap().attr.mode = REGULAR);
    bad(|s| s.edit(1).unwrap().attr.mode |= 0o200000);
    bad(|s| {
        let root = s.edit(1).unwrap();
        root.names.insert(b"loop".to_vec(), 1);
        root.attr.links += 1;
    });
    bad(|s| {
        s.edit(1).unwrap().names.clear();
    });
    bad(|s| {
        s.edit(1).unwrap().names.insert(b"bad".to_vec(), 100);
    });
    bad(|s| s.edit(2).unwrap().attr.mode = 0);
    bad(|s| s.edit(2).unwrap().attr.links = 2);
    bad(|s| s.edit(2).unwrap().attr.size = 0);
    bad(|s| s.edit(2).unwrap().attr.size = u64::MAX);
    bad(|s| {
        s.edit(2).unwrap().names.insert(b"x".to_vec(), 1);
    });
    bad(|s| s.edit(2).unwrap().records.get_mut(&0).unwrap().ptr.block = 0);
    bad(|s| s.edit(2).unwrap().records.get_mut(&0).unwrap().stored = 0);
    bad(|s| s.edit(2).unwrap().records.get_mut(&0).unwrap().stored = 5);
    bad(|s| s.edit(2).unwrap().records.get_mut(&0).unwrap().codec = Codec::Zle);
    bad(|s| {
        let n = s.edit(2).unwrap();
        n.attr.size = 8192;
        n.records.insert(1, n.records[&0]);
    });
    bad(|s| {
        s.next = 4;
        s.nodes
            .insert(3, Arc::new(Node::new(3, DIRECTORY, 0, 0, 0)));
    });
}
#[test]
fn malformed_catalog_is_rejected_without_panics() {
    let src = state().serialize().unwrap();
    assert_eq!(
        State::deserialize(&src, false)
            .unwrap()
            .serialize()
            .unwrap(),
        src
    );
    for n in 0..src.len() {
        assert!(State::deserialize(&src[..n], false).is_err());
    }
    let mut trailing = src.clone();
    trailing.push(0);
    assert!(State::deserialize(&trailing, false).is_err());
    let mut dup = src.clone();
    dup[84..92].copy_from_slice(&1u64.to_le_bytes());
    assert!(State::deserialize(&dup, false).is_err());
    let mut name = src.clone();
    name[81] = b'/';
    assert!(State::deserialize(&name, false).is_err());
    let mut codec = src.clone();
    codec[160] = 99;
    assert!(matches!(
        State::deserialize(&codec, false),
        Err(Error::Unsupported)
    ));
    let mut ext = src.clone();
    ext[136] = 2;
    ext.extend_from_slice(&src[140..]);
    assert!(State::deserialize(&ext, false).is_err());
    let mut names = src.clone();
    names[64] = 2;
    names.splice(84..84, src[72..84].iter().copied());
    assert!(State::deserialize(&names, false).is_err());
}
#[test]
fn bitmap_bounds_fragmentation_wraparound() {
    assert!(matches!(Map::new(31), Err(Error::Invalid)));
    let mut m = Map::new(32).unwrap();
    assert_eq!(m.claim(32, 1), Err(Error::Corrupt));
    assert_eq!(m.claim(31, 2), Err(Error::Corrupt));
    assert_eq!(m.claim(2, 0), Err(Error::Corrupt));
    assert_eq!(m.take(0), Err(Error::Exhausted));
    assert_eq!(m.take(6), Ok(2));
    m.claim(8, 8).unwrap();
    assert_eq!(m.take(2), Ok(16));
    assert_eq!(m.take(14), Ok(18));
    assert_eq!(m.free(), 0);
    let mut m = Map::new(32).unwrap();
    for i in (3..32).step_by(2) {
        m.claim(i, 1).unwrap();
    }
    m.cursor = 30;
    assert_eq!(m.take(2), Err(Error::Exhausted));
    assert_eq!(m.take(1), Ok(30));
    assert_eq!(m.take(1), Ok(2));
    assert_eq!(m.free(), 13);
}
#[test]
fn stream_graph_and_catalog_corruption() {
    let mut s = state();
    s.nodes.insert(3, Arc::new(Node::new(3, REGULAR, 0, 0, 0)));
    s.next = 4;
    s.streams.insert((2, b"ad".to_vec()), 3);
    s.edit(3).unwrap().owner = Some(2);
    check(&s).unwrap();
    let data = s.serialize().unwrap();
    let saved = State::deserialize(&data, true).unwrap();
    check(&saved).unwrap();
    assert_eq!(saved.stream(2, b"ad"), Ok(3));
    assert!(State::deserialize(&data, false).is_err());
    let start = data.len() - 27;
    for i in start..data.len() {
        assert!(State::deserialize(&data[..i], true).is_err());
    }
    let mut bad = data.clone();
    bad[start] = 0;
    assert!(State::deserialize(&bad, true).is_err());
    bad[start] = 2;
    bad.extend_from_slice(&data[start + 8..]);
    assert!(State::deserialize(&bad, true).is_err());
    for (owner, name, id) in [
        (2, b"::", 3),
        (99, b"ab", 3),
        (2, b"ab", 1),
        (1, b"ab", 2),
        (3, b"ab", 3),
        (2, b"ab", 99),
    ] {
        let mut bad = s.clone();
        bad.streams.clear();
        bad.streams.insert((owner, name.to_vec()), id);
        assert!(check(&bad).is_err());
    }
    s.streams.insert((1, b"copy".to_vec()), 3);
    assert!(check(&s).is_err());
}

#[test]
fn enforce_catalog_budget_for_objects_and_names() {
    let mut s = state();
    let limit = s.serialize().unwrap().len();
    assert_eq!(s.encode_catalog(limit - 1), Err(Error::TooLarge));
    s.streams.insert((2, b"metadata".to_vec()), 3);
    assert_eq!(s.encode_catalog(limit + 8), Err(Error::TooLarge));
}
#[test]
fn validate_supported_record_policies_and_missing_stream_ids() {
    let mut s = state();
    for (codec, policy) in [(Codec::Zle, Policy::Zle), (Codec::Zstd, Policy::Zstd)] {
        let rec = s.edit(2).unwrap().records.get_mut(&0).unwrap();
        rec.codec = codec;
        rec.stored = 12;
        let geo = Geometry {
            blocks: 64,
            uuid: [0; 16],
            policy,
            compatible: 0,
            ro: 0,
        };
        s.validate(geo, &mut Map::new(64).unwrap()).unwrap();
        let data = s.serialize().unwrap();
        assert_eq!(
            State::deserialize(&data, false).is_ok(),
            codec != Codec::Zstd || cfg!(feature = "host-zstd")
        );
    }
    let mut s = state();
    s.streams.insert((2, b"no-target".to_vec()), 500);
    assert!(matches!(
        State::deserialize(&s.serialize().unwrap(), true),
        Err(Error::Corrupt)
    ));
}
