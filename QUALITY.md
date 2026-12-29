# AGE2 verification

Use disposable images. The Debian job builds with the distribution toolchain
and locked, offline Cargo dependencies. Package installation, a format and
read-only scrub, and both metadata and payload recovery checks precede upload.
GitHub Actions also mounts the installed binaries outside the build container
using the runner's unprivileged FUSE helper. GitLab needs a FUSE runner and
REQUIRE_FUSE=1 to run live mounts.

## Checks and changes

| Change | Failure addressed | Test |
| --- | --- | --- |
| Publish data before the inactive header and retain two root maps | Partial writes, lost flushes and premature reuse | All 28 commit cut states plus a 512-operation deterministic chaos model |
| Verify metadata structure, owner graph, extents and payloads separately | Alias loops, overlapping ranges, malformed streams, nonzero tails | Internal catalog tests, multi-page image tests, full scrub |
| Keep read-only guards on fallback and stop after failed I/O | An older root could allow writes or a failed device could accept another commit | Damaged newest payload, failed publication and failed final close |
| Use runtime Debian library dependencies and libfuse init options | Wrong runtime package name and mount options | dpkg-shlibdeps, installation, real mount and read-only remount |
| Revalidate FUSE aliases and use direct I/O | Stale size, time or bytes through another hard link | Two-name truncate, time update and content comparison |
| Attach data streams to owners, check share rules before mutations | Losing streams across aliases and truncating through a conflicting handle | UTF-16 paths, 4096 share pairs, deletion, sparse named data and cut tests |
| Bound the xattr bridge and test callbacks directly | Silent truncation or ignored invalid requests | Kernel operations plus a separate instrumented executable for invalid requests |
| Test CPU fallback and malformed but correctly hashed compressed records | Device-specific and decode error paths were untested | CRC comparison and checksum-preserving fixture edits |

## Reproduce

Run from the root with libzstd installed and LLVM tools matching rustc.

```sh
cargo test --locked --offline --release --features volume,host-zstd
cargo test --locked --offline --release --manifest-path host/Cargo.toml
cargo test --locked --offline --release
cargo build --locked --offline --release --features volume --target x86_64-unknown-uefi
sh ci/coverage.sh
crapper --root . --use-existing-coverage --threshold 9.999 src host/src
dryer --root . --threshold 0.8 src host/src
mutator --root . --use-existing-coverage --mutate-all --max-workers 3 --test-command 'CARGO_PROFILE_TEST_DEBUG=0 cargo test --offline --locked --features volume,host-zstd --lib --test volume --test ntfs2000 -q -- nt_ named_streams stream_ metadata_only_handles all_reduced_share_combinations raw_share_access_classes case_folding' src/volume/streams.rs src/windows.rs src/windows/session.rs
```

The LCOV file covers the Rust implementation and host tools for the selected
build. Tests, examples, the Rust sysroot and vendored dependencies are separate.
The job requires 100% Rust source lines and functions. Region coverage is
reported independently. The C check uses gcov on host/fuse.c, including both
live operations and callback probes. The packaged binary has no probe mode.
Line coverage does not imply full region, branch, CPU or fault coverage.

The focused mutation run initially killed 69 of 73 mutations. Tests for
invalid stream types on existing owners, metadata-only handles during
delete access in either order and non-null handles now kill all 73.
This result covers the stream and Windows modules only. Run a broader mutation
campaign on an idle, unchanged checkout before release. A previous full-tree
attempt overlapped development and had baseline failures, so it cannot
establish a release score. Physical power cuts, hardware measurements and
differential Windows testing remain outstanding.
