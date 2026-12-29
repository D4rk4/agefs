# AgeFS

Experimental Rust CoW storage engine for AgeNTOS. Target workloads include Win16,
Win32 and NT server applications. **No mountable filesystem yet.** Never use this
experiment on a real volume. No stable disk ABI or license has been selected.

[Design and milestones](DESIGN.md) · [Crash tests](tests/lab.rs) · [Benchmark](examples/bench.rs)

The default library is no_std, has no dependencies and uses caller-owned buffers.
The host-zstd feature links system libzstd and may allocate inside the codec.
It is for host experiments only. A volume requiring Zstd needs a decoder at boot.

## Reproduce

Use current stable Rust, the x86_64-unknown-uefi target and optionally libzstd.
On Homebrew set RUSTFLAGS="-L $(brew --prefix zstd)/lib" for host builds only.

    cargo test --offline
    cargo build --offline --release --target x86_64-unknown-uefi
    cargo test --offline --features host-zstd
    cargo run --offline --release --example bench --features host-zstd
    cargo clippy --offline --all-targets --all-features -- -D warnings

The benchmark reports median throughput over five passes of 8 MiB each,
reusing one hot record. Includes encoding and CRC32C of stored bytes. Excludes
storage, metadata, flushes and decoding. Allocated size rounds payload to 4 KiB.
The lab reserves fixed banks regardless of payload size. It cannot measure free
space recovered on a real filesystem.
