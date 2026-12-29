//! CPU-only comparison. One hot input, no device access or decompression.
use agefs::{
    crc32c,
    integrity::{hash, portable},
    MAX,
};
use std::{hint::black_box, time::Instant};

fn measure<T>(input: &[u8], f: impl Fn(&[u8]) -> T) -> f64 {
    let reps = 4 * 1024 * 1024 / input.len();
    let mut samples = [0.; 5];
    for s in &mut samples {
        let now = Instant::now();
        for _ in 0..reps {
            black_box(f(black_box(input)));
        }
        *s = now.elapsed().as_secs_f64();
    }
    samples.sort_by(f64::total_cmp);
    4.0 / samples[2]
}
fn main() {
    println!("bytes portable_BLAKE3 selected_BLAKE3 legacy_CRC32C  (MiB/s)");
    let data = core::array::from_fn::<_, MAX, _>(|i| (i % 251) as u8);
    for n in [128, 4096, 16384, MAX] {
        let input = &data[..n];
        assert_eq!(portable(input), hash(input));
        println!(
            "{n} {:.0} {:.0} {:.0}",
            measure(input, portable),
            measure(input, hash),
            measure(input, crc32c)
        );
    }
}
