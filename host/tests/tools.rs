use std::{fs::OpenOptions, os::unix::fs::FileExt, process::Command};
#[test]
fn cli_images_and_repair() {
    let root = std::env::temp_dir().join(format!("agefs-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mkfs = env!("CARGO_BIN_EXE_mkfs-agefs");
    let fsck = env!("CARGO_BIN_EXE_fsck-agefs");
    let run = |exe: &str, args: &[&str]| {
        Command::new(exe)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
            .unwrap()
    };
    assert_ne!(run(mkfs, &[]), 0);
    assert_ne!(run(mkfs, &["bad", "0"]), 0);
    assert_ne!(run(mkfs, &["bad", "42", "badcodec"]), 0);
    assert_ne!(run(fsck, &[]), 0);
    assert_ne!(run(fsck, &["-f", "missing"]), 0);
    assert_ne!(run(fsck, &["missing"]), 0);
    assert_eq!(run(mkfs, &["default"]), 0);
    assert_eq!(run(mkfs, &["absent/path"]), 1);
    for policy in ["off", "zle", "zstd"] {
        assert_eq!(run(mkfs, &[policy, "1", policy]), 0);
        assert_ne!(run(mkfs, &[policy, "1"]), 0);
        assert_eq!(run(fsck, &[policy]), 0);
        let image = root.join(policy);
        let file = OpenOptions::new().write(true).open(&image).unwrap();
        file.write_all_at(&[0xAA], 400).unwrap();
        let before = std::fs::read(&image).unwrap();
        assert_eq!(run(fsck, &["-n", policy]), 4);
        assert_eq!(std::fs::read(&image).unwrap(), before);
        assert_eq!(run(fsck, &["--repair", policy]), 1);
        assert_eq!(run(fsck, &["--repair", policy]), 0);
        assert_eq!(run(fsck, &["-n", policy]), 0);
        for at in [400, 4496] {
            file.write_all_at(&[0xAA], at).unwrap();
        }
        assert_eq!(run(fsck, &["--repair", policy]), 4);
    }
    std::fs::remove_dir_all(&root).unwrap();
}
