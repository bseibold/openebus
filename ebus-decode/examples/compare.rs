//! Decodes telegrams with two definition files and reports the differences.
//!
//! Usage: compare OLD.toml NEW.toml < telegrams.csv
//! Input lines: `src,dst,pb,sb,data,response` in hex (response may be empty).

use std::collections::BTreeMap;
use std::io::BufRead;

use ebus_decode::{Decoded, Definitions, Frame};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok())
        .collect()
}

fn readings(d: Option<Decoded>) -> BTreeMap<(String, String), String> {
    d.map(|d| {
        d.readings
            .into_iter()
            .map(|r| ((d.device.clone(), r.name), r.value.to_string()))
            .collect()
    })
    .unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let old = Definitions::load(&args[1]).unwrap();
    let new = Definitions::load(&args[2]).unwrap();
    let (mut total, mut same) = (0u64, 0u64);
    let mut lost: BTreeMap<String, u64> = BTreeMap::new();
    let mut changed: BTreeMap<String, (u64, String)> = BTreeMap::new();
    let mut renamed: BTreeMap<String, u64> = BTreeMap::new();
    let mut added: BTreeMap<String, u64> = BTreeMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.trim().split(',').collect();
        if f.len() < 6 {
            continue;
        }
        let (src, dst, pb, sb) = (hex(f[0]), hex(f[1]), hex(f[2]), hex(f[3]));
        if src.len() != 1 || dst.len() != 1 || pb.len() != 1 || sb.len() != 1 {
            continue;
        }
        let data = hex(f[4]);
        let response = hex(f[5]);
        let frame = Frame {
            src: src[0],
            dst: dst[0],
            pb: pb[0],
            sb: sb[0],
            data: &data,
            response: (!f[5].is_empty()).then_some(&response[..]),
        };
        total += 1;
        let a = readings(old.decode(&frame));
        let b = readings(new.decode(&frame));
        if a == b {
            same += 1;
            continue;
        }
        for (k, v) in &a {
            match b.get(k) {
                Some(w) if w == v => {}
                Some(w) => {
                    let e = changed.entry(format!("{}.{}", k.0, k.1)).or_default();
                    e.0 += 1;
                    e.1 = format!("{v} -> {w}");
                }
                None if k.1.starts_with("reg_") => {
                    let to: Vec<_> = b.keys().map(|k| k.1.clone()).collect();
                    *renamed
                        .entry(format!("{}.{} -> {}", k.0, k.1, to.join("+")))
                        .or_default() += 1;
                }
                None => *lost.entry(format!("{}.{}", k.0, k.1)).or_default() += 1,
            }
        }
        for k in b.keys() {
            if !a.contains_key(k) && !a.keys().any(|o| o.1.starts_with("reg_")) {
                *added.entry(format!("{}.{}", k.0, k.1)).or_default() += 1;
            }
        }
    }
    println!("{total} telegrams, {same} decoded the same");
    println!("\nLOST (old value missing in new):");
    for (k, n) in &lost {
        println!("  {k}: {n}");
    }
    println!("\nCHANGED value:");
    for (k, (n, ex)) in &changed {
        println!("  {k}: {n} (e.g. {ex})");
    }
    println!("\nNEW values:");
    for (k, n) in &added {
        println!("  {k}: {n}");
    }
    println!("\nunknown registers now named:");
    for (k, n) in &renamed {
        println!("  {k}: {n}");
    }
}
