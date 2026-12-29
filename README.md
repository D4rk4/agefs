# AgeFS

Experimental CoW filesystem for AgeNTOS. [AGE2](AGE2.md) supports
multiblock images, directories, sparse files, hard links, named data streams and a Linux FUSE3
adapter. Use disposable images only. The disk ABI is experimental.
No project license has been selected. Third-party BLAKE3 code retains its
[license](vendor/blake3/LICENSE_CC0).

[Debian 13 build](https://github.com/D4rk4/agefs/actions/workflows/debian.yml) ·
[Usage and recovery](AGE2.md) · [Windows behavior and gaps](NTFS2000.md) · [I/O planning](IO.md) · [Tests](tests) · [Verification](QUALITY.md)

The default no_std build keeps the original [AGE1 record lab](FORMAT.md).
Enable volume for AGE2 with alloc. The POSIX tools use host-zstd. The optional
host-blake3 backend links libblake3 1.x. [Design notes](DESIGN.md) describe
the long-term architecture.

## Reproduce

Use current stable Rust and the x86_64-unknown-uefi target.

    cargo test --locked --offline
    cargo build --locked --offline --release --target x86_64-unknown-uefi
    cargo clippy --locked --offline --all-targets --all-features -- -D warnings
    cargo run --locked --offline --release --example integrity

With both native libraries in the host linker path, run the commands below.
On Apple Silicon Homebrew use RUSTFLAGS="-L /opt/homebrew/lib" for host builds.

    cargo test --locked --offline --all-features
    cargo run --locked --offline --release --example integrity --features host-blake3
    cargo run --locked --offline --release --example bench --all-features

The integrity benchmark compares portable BLAKE3, the selected backend and
legacy CRC32C over five passes of 4 MiB each. The codec benchmark includes
encoding and BLAKE3 over stored bytes, five passes of 8 MiB each. Both report
median throughput over a hot in-memory input. Neither measures device IOPS,
metadata, flush latency or cold reads. The fixed banks reserve the same space
regardless of compression.
