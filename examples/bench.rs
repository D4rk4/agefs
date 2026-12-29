use agefs::*;
use std::{hint::black_box, time::Instant};
fn main() {
    let mut buf = [0; MAX];
    let mut scratch = [0; MAX];
    let mut state = 1u32;
    println!("bytes pattern policy codec allocated encode+blake3_MiB/s");
    for n in [BLOCK, 16384, MAX] {
        for pattern in ["pages", "text", "noise"] {
            for (i, b) in buf[..n].iter_mut().enumerate() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *b = match pattern {
                    "pages" if i % 4096 >= 512 => 0,
                    "text" => b"AgeNTOS record. "[i % 16],
                    _ => state as u8,
                };
            }
            for p in [Policy::Off, Policy::Zle, Policy::Zstd] {
                if !cfg!(feature = "host-zstd") && p == Policy::Zstd {
                    continue;
                }
                let count = 8 * 1024 * 1024 / n;
                let mut times = [0f64; 5];
                for t in &mut times {
                    let start = Instant::now();
                    for _ in 0..count {
                        let (_, d) = encode(black_box(&buf[..n]), p, &mut scratch).unwrap();
                        black_box(integrity::hash(black_box(d)));
                    }
                    *t = start.elapsed().as_secs_f64();
                }
                times.sort_by(f64::total_cmp);
                let (c, d) = encode(&buf[..n], p, &mut scratch).unwrap();
                println!(
                    "{n} {pattern} {p:?} {c:?} {} {:.0}",
                    physical(d.len()),
                    8.0 / times[2]
                );
            }
        }
    }
}
