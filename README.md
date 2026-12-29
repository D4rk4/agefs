# AgeFS

Experimental Rust CoW storage engine for AgeNTOS, from the x86-64 Dell Wyse
3040 to Windows-compatible server workloads. **No mountable filesystem yet.**
Use disposable images only. No stable disk ABI or project license has been
selected. Third-party BLAKE3 code retains its own [license](vendor/blake3/LICENSE_CC0).

[Design](DESIGN.md) · [AGE1 format](FORMAT.md) · [I/O planning](IO.md) · [Tests](tests)

Two small experiments share a no_std library. The single-record checkpoint
engine tests BLAKE3 integrity, compression and recovery. The independent
write planner tests bounded batches, fresh physical placement and sequential
zone rules. It is not wired to an NVMe or SMR driver. The fixed checkpoint
layout refuses writes on sequential-write-required regions. AGE0 images are
incompatible.

The default build uses a vendored portable Rust implementation of BLAKE3.
No registry downloads, allocator or SIMD are required. The optional host
features link system libzstd and libblake3 1.x. Zstd may allocate internally.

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
