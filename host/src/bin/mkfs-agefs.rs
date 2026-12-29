use agefs::Policy;
use std::process::ExitCode;
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let usage = || {
        eprintln!("usage: mkfs.agefs NEW_IMAGE [MiB [off|zle|zstd]]");
        ExitCode::from(2)
    };
    if args.is_empty() || args.len() > 3 {
        return usage();
    }
    let size = match args.get(1) {
        None => 64,
        Some(s) => s.to_string_lossy().parse().unwrap_or(0),
    };
    let Some(policy) = policy(args.get(2)) else {
        return usage();
    };
    match agefs_host::create(args[0].as_ref(), size, policy) {
        Ok(v) => {
            println!(
                "AGE2 {} blocks, 4096 bytes/block, {policy:?}, UUID {:032x}",
                v.blocks(),
                u128::from_be_bytes(v.uuid())
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mkfs.agefs: {e:?}");
            ExitCode::FAILURE
        }
    }
}
fn policy(raw: Option<&std::ffi::OsString>) -> Option<Policy> {
    match raw.map(|p| p.to_string_lossy()).as_deref() {
        None | Some("off") => Some(Policy::Off),
        Some("zle") => Some(Policy::Zle),
        Some("zstd") => Some(Policy::Zstd),
        _ => None,
    }
}
