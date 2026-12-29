# BLAKE3 reference implementation

From [BLAKE3-team/BLAKE3 1.8.2](https://github.com/BLAKE3-team/BLAKE3/tree/1.8.2/reference_impl).
Authors include Jack O'Connor and Samuel Neves. Distributed here under the
upstream CC0-1.0 option. See LICENSE_CC0. This license applies to the upstream
material only.

The only source change is a leading `#![no_std]`. The local manifest marks the
crate private and identifies the license. The AgeFS tests include the first 32
bytes of the unkeyed hash vectors from the same tag. To verify provenance,
compare these Git blob IDs after removing the extra line from the Rust file.

| Upstream path | Blob |
| --- | --- |
| reference_impl/reference_impl.rs | bc6138350c5e1d56f2addc21f6da8d20dbe674fc |
| LICENSE_CC0 | 0e259d42c996742e9e3cba14c677129b2c1b6311 |
| test_vectors/test_vectors.json | f6da91792c6cdf5c6a0f6dad01803045bb204a68 |
