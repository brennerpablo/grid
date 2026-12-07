//! Writes a huge, lean CSV for testing: `id,v` where `id` is the row number
//! (so row N in grid shows id N) and `v` a pseudo-random digit.
//!
//!     cargo run --release --example bigcsv -- 1_000_000_000 samples/bilhao.csv
//!
//! About 12 bytes a row: a billion rows is ~12 GB.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let rows: u64 = args
        .next()
        .and_then(|s| s.replace(['_', '.'], "").parse().ok())
        .unwrap_or(1_000_000);
    let path = args.next().unwrap_or_else(|| "big.csv".into());
    let started = Instant::now();
    let mut out = BufWriter::with_capacity(8 << 20, File::create(&path)?);
    out.write_all(b"id,v\n")?;

    // The id as ASCII digits, incremented in place.
    let mut digits = vec![b'0'];
    let mut buf = Vec::with_capacity(1 << 20);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in 1..=rows {
        let mut j = digits.len();
        loop {
            if j == 0 {
                digits.insert(0, b'1');
                break;
            }
            j -= 1;
            if digits[j] == b'9' {
                digits[j] = b'0';
            } else {
                digits[j] += 1;
                break;
            }
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        buf.extend_from_slice(&digits);
        buf.extend_from_slice(&[b',', b'0' + (x % 10) as u8, b'\n']);
        if buf.len() > (1 << 20) - 32 {
            out.write_all(&buf)?;
            buf.clear();
        }
        if i % 100_000_000 == 0 {
            eprintln!("{i} linhas, {:.0?}", started.elapsed());
        }
    }
    out.write_all(&buf)?;
    out.flush()?;
    eprintln!("{rows} linhas em {path}, {:.1?}", started.elapsed());
    Ok(())
}
