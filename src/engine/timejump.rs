// English comments: timestamp jump over raw bytes (no per-line Doc access).
// Monotonic logs: byte-offset bisection (a few page reads, milliseconds even
// on 50 GB). Otherwise: parallel linear scan for the FIRST line whose stamp
// is >= target (rayon, line-aligned chunks, cancellable).

use std::sync::atomic::{AtomicBool, Ordering};

use super::decode::Encoding;

/// Seconds (reference zone) of a line head: ISO fast path, then the other
/// built-in grammars (Apache, Tomcat, syslog, Nginx, logfmt). Indented
/// continuation lines (stack traces) are rejected without regex work.
fn line_ts(line: &[u8], enc: Encoding) -> Option<i64> {
    let head = &line[..line.len().min(if enc.is_wide() { 1024 } else { 512 })];
    let text = super::decode::decode_bytes(head, enc);
    if let Some(ms) = super::formats::TsParser::IsoPrefix.ts_ms(&text) {
        return Some(ms.div_euclid(1000));
    }
    match text.as_bytes().first() {
        None | Some(b' ') | Some(b'\t') => None,
        _ => super::formats::line_ts_ms(&text).map(|ms| ms.div_euclid(1000)),
    }
}

fn nl_unit(data: &[u8], i: usize, enc: Encoding) -> bool {
    match enc {
        Encoding::Utf16Le => data[i] == 0x0A && data.get(i + 1) == Some(&0),
        Encoding::Utf16Be => data[i] == 0 && data.get(i + 1) == Some(&0x0A),
        _ => data[i] == b'\n',
    }
}

/// End of the line starting at `s` (exclusive, before the newline) and the
/// start of the next line.
fn line_bounds(data: &[u8], s: usize, enc: Encoding) -> (usize, usize) {
    if !enc.is_wide() {
        return match memchr::memchr(b'\n', &data[s..]) {
            Some(r) => (s + r, s + r + 1),
            None => (data.len(), data.len()),
        };
    }
    let mut i = s;
    while i + 1 < data.len() {
        if nl_unit(data, i, enc) {
            return (i, i + 2);
        }
        i += 2;
    }
    (data.len(), data.len())
}

/// Start of the line containing byte `p` (unit-aligned for UTF-16).
fn snap(data: &[u8], p: usize, enc: Encoding, bom: usize) -> usize {
    let p = p.clamp(bom, data.len());
    if !enc.is_wide() {
        return memchr::memrchr(b'\n', &data[bom..p]).map(|r| bom + r + 1).unwrap_or(bom);
    }
    let mut i = p - ((p - bom) % 2);
    while i >= bom + 2 {
        if nl_unit(data, i - 2, enc) {
            return i;
        }
        i -= 2;
    }
    bom
}

/// First stamped line starting at/after line start `from` (< `limit`).
fn next_stamp(data: &[u8], from: usize, limit: usize, enc: Encoding) -> Option<(usize, i64)> {
    let mut s = from;
    let mut scanned = 0usize;
    while s < limit.min(data.len()) && scanned < 4 * 1024 * 1024 {
        let (e, next) = line_bounds(data, s, enc);
        if let Some(t) = line_ts(&data[s..e], enc) {
            return Some((s, t));
        }
        scanned += next - s;
        if next <= s {
            break;
        }
        s = next;
    }
    None
}

/// True when sampled stamps never decrease (bisection is then valid).
pub fn looks_monotonic(data: &[u8], enc: Encoding, bom: usize) -> bool {
    let len = data.len();
    if len <= bom {
        return false;
    }
    let mut prev: Option<i64> = None;
    let mut seen = 0;
    for k in 0..=32u64 {
        let p = bom + ((len - bom) as u64 * k / 32) as usize;
        let s = snap(data, p.min(len.saturating_sub(1)), enc, bom);
        if let Some((_, t)) = next_stamp(data, s, len, enc) {
            if let Some(q) = prev {
                if t < q {
                    return false;
                }
            }
            prev = Some(t);
            seen += 1;
        }
    }
    seen >= 2
}

/// Byte offset of the first line whose timestamp is >= `target`.
/// None when no such line exists (or cancelled).
pub fn find_at_or_after(data: &[u8], enc: Encoding, bom: usize, target: i64, cancel: &AtomicBool) -> Option<usize> {
    let len = data.len();
    if len <= bom {
        return None;
    }
    if looks_monotonic(data, enc, bom) {
        let (mut lo, mut hi) = (bom, len);
        while hi - lo > 256 * 1024 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mid = snap(data, lo + (hi - lo) / 2, enc, bom).max(lo);
            if mid <= lo {
                break;
            }
            match next_stamp(data, mid, hi, enc) {
                Some((p, t)) if t < target => lo = line_bounds(data, p, enc).1,
                _ => hi = mid,
            }
        }
        // Linear finish inside the remaining window (and beyond, if the
        // window held no qualifying stamp).
        let mut s = lo;
        while s < len {
            let (e, next) = line_bounds(data, s, enc);
            if let Some(t) = line_ts(&data[s..e], enc) {
                if t >= target {
                    return Some(s);
                }
            }
            if next <= s {
                break;
            }
            s = next;
        }
        return None;
    }
    linear_parallel(data, enc, bom, target, cancel)
}

fn linear_parallel(data: &[u8], enc: Encoding, bom: usize, target: i64, cancel: &AtomicBool) -> Option<usize> {
    use rayon::prelude::*;
    const CHUNK: usize = 8 * 1024 * 1024;
    let mut bounds = vec![bom];
    let mut pos = bom;
    while pos + CHUNK < data.len() {
        // Next line start after the raw split point (unit-aligned).
        let raw = pos + CHUNK;
        let raw = if enc.is_wide() { raw - ((raw - bom) % 2) } else { raw };
        let (_, next) = line_bounds(data, raw, enc);
        if next >= data.len() {
            break;
        }
        bounds.push(next);
        pos = next;
    }
    bounds.push(data.len());
    let firsts: Vec<Option<usize>> = (0..bounds.len() - 1)
        .into_par_iter()
        .map(|i| {
            let (mut s, e) = (bounds[i], bounds[i + 1]);
            let mut k = 0u32;
            while s < e {
                k = k.wrapping_add(1);
                if k.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let (le, next) = line_bounds(data, s, enc);
                if let Some(t) = line_ts(&data[s..le], enc) {
                    if t >= target {
                        return Some(s);
                    }
                }
                if next <= s {
                    break;
                }
                s = next;
            }
            None
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    firsts.into_iter().flatten().next()
}

/// Line-range bounds for a time window: (first byte with ts >= t0,
/// first byte with ts > t1 = exclusive end). End = file length if none.
pub fn range_bytes(
    data: &[u8],
    enc: Encoding,
    bom: usize,
    t0: i64,
    t1: i64,
    cancel: &AtomicBool,
) -> Option<(usize, usize)> {
    let a = find_at_or_after(data, enc, bom, t0, cancel)?;
    let b = find_at_or_after(data, enc, bom, t1.saturating_add(1), cancel).unwrap_or(data.len());
    if b <= a {
        return None;
    }
    Some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(i: u64) -> String {
        let d = 10 + i / 86_400;
        let h = (i / 3600) % 24;
        let m = (i / 60) % 60;
        let s = i % 60;
        format!("2026-10-{:02} {:02}:{:02}:{:02}", d, h, m, s)
    }

    #[test]
    fn bisect_and_linear_agree_with_naive() {
        // Monotonic: one stamp per 2 s, plus unstamped stack lines.
        let mut data = String::new();
        for i in 0..60_000u64 {
            data.push_str(&format!("{} INFO req {}\n", ts(i * 2), i));
            if i % 7 == 0 {
                data.push_str("    at com.app.Foo.bar(Foo.java:1)\n");
            }
        }
        let b = data.as_bytes();
        let no = AtomicBool::new(false);
        assert!(looks_monotonic(b, Encoding::Utf8, 0));
        for target_i in [0u64, 1, 2, 777, 59_999 * 2, 59_999 * 2 + 1] {
            let target = crate::engine::Doc::parse_timestamp_prefix(&ts(target_i)).unwrap();
            let got = find_at_or_after(b, Encoding::Utf8, 0, target, &no);
            let naive = data
                .split_inclusive('\n')
                .scan(0usize, |off, l| {
                    let s = *off;
                    *off += l.len();
                    Some((s, l))
                })
                .find(|(_, l)| crate::engine::Doc::parse_timestamp_prefix(l).map(|t| t >= target).unwrap_or(false))
                .map(|(s, _)| s);
            assert_eq!(got, naive, "target {}", target_i);
            assert_eq!(linear_parallel(b, Encoding::Utf8, 0, target, &no), naive);
        }
        // Non-monotonic: shuffled blocks -> linear path, first in file order.
        let mut shuffled = String::new();
        for i in (0..2000u64).rev() {
            shuffled.push_str(&format!("{} x\n", ts(i)));
        }
        let sb = shuffled.as_bytes();
        assert!(!looks_monotonic(sb, Encoding::Utf8, 0));
        let target = crate::engine::Doc::parse_timestamp_prefix(&ts(1000)).unwrap();
        assert_eq!(find_at_or_after(sb, Encoding::Utf8, 0, target, &no), Some(0));
        // Range: [t0, t1] inclusive.
        let t0 = crate::engine::Doc::parse_timestamp_prefix(&ts(10)).unwrap();
        let t1 = crate::engine::Doc::parse_timestamp_prefix(&ts(20)).unwrap();
        let (a, e) = range_bytes(b, Encoding::Utf8, 0, t0, t1, &no).unwrap();
        let slice = &data[a..e];
        assert!(slice.starts_with(&ts(10)));
        assert!(slice.lines().rfind(|l| l.starts_with("2026")).unwrap().starts_with(&ts(20)));
    }
}
