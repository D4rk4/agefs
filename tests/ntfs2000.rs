use agefs::windows::*;

#[test]
fn metadata_only_handles_do_not_take_share_slots() {
    let meta = Open {
        access: 0,
        share: 0,
    };
    for access in 1..8 {
        for share in 0..8 {
            let other = Open { access, share };
            assert!(meta.compatible(other) && other.compatible(meta));
        }
    }
}
#[test]
fn all_reduced_share_combinations() {
    for access in 0..8 {
        for share in 0..8 {
            for new_access in 0..8 {
                for new_share in 0..8 {
                    let a = Open { access, share };
                    let b = Open {
                        access: new_access,
                        share: new_share,
                    };
                    let mut allowed = true;
                    if access != 0 && new_access != 0 {
                        for class in [READ, WRITE, DELETE] {
                            if (access & class != 0 && new_share & class == 0)
                                || (new_access & class != 0 && share & class == 0)
                            {
                                allowed = false;
                            }
                        }
                    }
                    assert_eq!(a.compatible(b), allowed);
                    assert_eq!(b.compatible(a), allowed);
                }
            }
        }
    }
}

#[test]
fn raw_share_access_classes() {
    for (rights, expected) in [
        (0x01, READ),
        (0x20, READ),
        (0x02, WRITE),
        (0x04, WRITE),
        (0x10000, DELETE),
        (0x10027, READ | WRITE | DELETE),
        (0x80 | 0x100, 0),
        (0x0002_0000, 0),
    ] {
        assert_eq!(
            Open::from_nt(rights, 7),
            Open {
                access: expected,
                share: 7
            }
        );
    }
}
#[test]
fn case_folding_is_per_utf16_unit() {
    let mut table = std::array::from_fn(|i| i as u16);
    table[0x0430] = 0x0410;
    table[0x61] = 0x41;
    assert!(compare(&[0x0430, 0x61], &[0x0410, 0x41], &table, false).is_eq());
    assert!(!compare(&[0x0430], &[0x0410], &table, true).is_eq());
    assert!(!compare(&[0xe9], &[0x65, 0x301], &table, false).is_eq());
    assert!(compare(&[0xd800], &[0xd800], &table, false).is_eq());
}
