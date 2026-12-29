use agefs::{io::Limits, Error, Result};
use std::{path::Path, process::ExitCode};
fn check(path: &Path, repair: bool) -> Result<u8> {
    let mut v = agefs_host::open(path, repair, true, Limits::WYSE)?;
    println!(
        "AGE2 generation {}, {} inodes, {} free of {} blocks",
        v.generation(),
        v.inode_count(),
        v.free_blocks(),
        v.blocks()
    );
    if v.healthy() {
        println!("both roots verified");
        return Ok(0);
    }
    eprintln!("one valid generation remains, the other failed validation");
    if !repair {
        return Ok(4);
    }
    v.repair()?;
    // Verify both roots under the same exclusive lock.
    let blocks = v.blocks();
    let checked = agefs_host::Image::open(v.into_device(), blocks, Limits::WYSE, true)?;
    if !checked.healthy() {
        return Err(Error::Corrupt);
    }
    println!("redundant header rebuilt and verified");
    Ok(1)
}
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (path, repair) = match &args[..] {
        [p] if !p.to_string_lossy().starts_with('-') => (p, false),
        [flag, p] if flag == "-n" || flag == "--repair" => (p, flag == "--repair"),
        _ => {
            eprintln!("usage: fsck.agefs [-n|--repair] IMAGE");
            return ExitCode::from(16);
        }
    };
    let code = check(path.as_ref(), repair).unwrap_or_else(|e| {
        eprintln!("fsck.agefs: {e:?}");
        if e == Error::Corrupt {
            4
        } else {
            8
        }
    });
    ExitCode::from(code)
}
