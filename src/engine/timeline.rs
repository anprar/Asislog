// English comments: full-file k-way merge timeline (no row cap).
// Each file is reduced (in parallel) to "groups": consecutive lines sharing
// one millisecond timestamp; unstamped lines (stack traces, wrapped SQL)
// inherit the previous stamp, so they stay attached to their record. A
// k-way heap merge then emits RUNS (file, first line, count, ts): the
// merged order costs ~32 B per run instead of a row per line, and any row
// of the merged view is located by binary search (navigable, virtualized).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};

use super::decode::Encoding;
use super::merge::MergeSource;

/// Contiguous lines of one file inside the merged order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// Milliseconds since epoch of the run's first line (i64::MIN = before
    /// the file's first stamp).
    pub ts: i64,
    pub file: u16,
    pub start_line: u64,
    pub count: u32,
}

/// Merged timeline over N files.
#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub runs: Vec<Run>,
    /// Rows before run i (prefix sums), len = runs.len().
    pub prefix: Vec<u64>,
    pub total: u64,
    pub sources: Vec<MergeSource>,
}

impl Timeline {
    /// (file index, 1-based line) of merged row `row` (0-based).
    pub fn locate(&self, row: u64) -> Option<(u16, u64)> {
        if row >= self.total {
            return None;
        }
        let i = self.prefix.partition_point(|&p| p <= row).saturating_sub(1);
        let r = self.runs.get(i)?;
        Some((r.file, r.start_line + (row - self.prefix[i])))
    }

    /// Run timestamp (ms) of merged row `row`.
    pub fn ts_of_row(&self, row: u64) -> Option<i64> {
        let i = self.prefix.partition_point(|&p| p <= row).saturating_sub(1);
        self.runs.get(i).map(|r| r.ts)
    }

    /// First merged row whose run timestamp is >= `ts_ms`.
    pub fn row_at_ts(&self, ts_ms: i64) -> u64 {
        let i = self.runs.partition_point(|r| r.ts < ts_ms);
        self.prefix.get(i).copied().unwrap_or(self.total)
    }

    /// Merged row showing (file, line), if that line is in the timeline.
    pub fn row_of(&self, file: u16, line: u64) -> Option<u64> {
        self.runs
            .iter()
            .enumerate()
            .find(|(_, r)| r.file == file && line >= r.start_line && line < r.start_line + r.count as u64)
            .map(|(i, r)| self.prefix[i] + (line - r.start_line))
    }
}

/// Millisecond timestamp of a line head (`YYYY-MM-DD HH:MM:SS[.,mmm]`,
/// optional leading `[`).
pub fn ts_ms(line: &[u8], enc: Encoding) -> Option<i64> {
    let head = &line[..line.len().min(if enc.is_wide() { 128 } else { 64 })];
    let text = super::decode::decode_bytes(head, enc);
    // ISO stamp incl. fraction and explicit offset (-> reference zone).
    super::formats::TsParser::IsoPrefix.ts_ms(&text)
}

/// "YYYY-MM-DD HH:MM:SS.mmm" (UTC civil) for display.
pub fn fmt_ms(ms: i64) -> String {
    if ms == i64::MIN {
        return String::from("-");
    }
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

/// One file -> groups (ts_ms, first line, count) + coverage stats.
pub fn file_groups(
    data: &[u8],
    enc: Encoding,
    bom: usize,
    name: &str,
    cancel: &AtomicBool,
) -> (Vec<(i64, u64, u32)>, MergeSource) {
    let wide = enc.is_wide();
    let le = enc == Encoding::Utf16Le;
    let mut groups: Vec<(i64, u64, u32)> = Vec::new();
    let mut src = MergeSource {
        file: name.to_string(),
        lines_scanned: 0,
        rows_kept: 0,
        min_ts: None,
        min_raw: String::new(),
        max_ts: None,
        max_raw: String::new(),
        ts_count: 0,
    };
    let mut cur_ts = i64::MIN;
    let mut ln = 0u64;
    // One grammar per file (ISO fast path, Apache/syslog/Tomcat/logfmt...).
    let parser = super::formats::TsParser::detect(&super::formats::head_lines(data, enc, bom, 200));
    let mut feed = |line: &[u8], groups: &mut Vec<(i64, u64, u32)>, src: &mut MergeSource| {
        ln += 1;
        let stamp = match parser {
            super::formats::TsParser::IsoPrefix => ts_ms(line, enc),
            p => {
                let head = &line[..line.len().min(if wide { 1024 } else { 512 })];
                p.ts_ms(&super::decode::decode_bytes(head, enc))
            }
        };
        if let Some(t) = stamp {
            cur_ts = t;
            src.ts_count += 1;
            let s = t.div_euclid(1000);
            if src.min_ts.map(|m| s < m).unwrap_or(true) {
                src.min_ts = Some(s);
            }
            if src.max_ts.map(|m| s > m).unwrap_or(true) {
                src.max_ts = Some(s);
            }
        }
        match groups.last_mut() {
            Some(g) if g.0 == cur_ts && g.2 < u32::MAX => g.2 += 1,
            _ => groups.push((cur_ts, ln, 1)),
        }
    };
    let body = &data[bom.min(data.len())..];
    let mut ls = 0usize;
    if wide {
        let mut i = 0usize;
        while i + 1 < body.len() {
            let nl = if le { body[i] == 0x0A && body[i + 1] == 0 } else { body[i] == 0 && body[i + 1] == 0x0A };
            if nl {
                feed(&body[ls..i], &mut groups, &mut src);
                ls = i + 2;
            }
            i += 2;
        }
    } else {
        for (k, r) in memchr::memchr_iter(b'\n', body).enumerate() {
            feed(&body[ls..r], &mut groups, &mut src);
            ls = r + 1;
            if k % 65_536 == 0 && cancel.load(Ordering::Relaxed) {
                return (Vec::new(), src);
            }
        }
    }
    if ls < body.len() {
        feed(&body[ls..], &mut groups, &mut src);
    }
    src.lines_scanned = ln;
    src.rows_kept = ln as usize;
    if let (Some(a), Some(b)) = (src.min_ts, src.max_ts) {
        src.min_raw = fmt_ms(a * 1000)[..19].to_string();
        src.max_raw = fmt_ms(b * 1000)[..19].to_string();
    }
    (groups, src)
}

/// Build the merged timeline over every input (parallel per file, then a
/// k-way heap merge ordered by (ts, file, line)). None when cancelled.
pub fn build(inputs: &[(&[u8], Encoding, usize, String)], cancel: &AtomicBool) -> Option<Timeline> {
    use rayon::prelude::*;
    // Per file: groups (ts_ms, first line, count) + coverage.
    type PerFile = (Vec<(i64, u64, u32)>, MergeSource);
    let per: Vec<PerFile> = inputs.par_iter().map(|(d, e, b, n)| file_groups(d, *e, *b, n, cancel)).collect();
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut heap: BinaryHeap<Reverse<(i64, u16, usize)>> = BinaryHeap::new();
    for (fi, (g, _)) in per.iter().enumerate() {
        if !g.is_empty() {
            heap.push(Reverse((g[0].0, fi as u16, 0)));
        }
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut prefix: Vec<u64> = Vec::new();
    let mut total = 0u64;
    let mut n = 0usize;
    while let Some(Reverse((ts, fi, gi))) = heap.pop() {
        n += 1;
        if n.is_multiple_of(1_000_000) && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (_, start, count) = per[fi as usize].0[gi];
        match runs.last_mut() {
            Some(r) if r.file == fi && r.start_line + r.count as u64 == start && (r.count as u64 + count as u64) <= u32::MAX as u64 => {
                r.count += count;
            }
            _ => {
                prefix.push(total);
                runs.push(Run { ts, file: fi, start_line: start, count });
            }
        }
        total += count as u64;
        if let Some(&(nts, _, _)) = per[fi as usize].0.get(gi + 1) {
            heap.push(Reverse((nts, fi, gi + 1)));
        }
    }
    Some(Timeline { runs, prefix, total, sources: per.into_iter().map(|(_, s)| s).collect() })
}

/// Stream the merged timeline to a text file: `ts | file:line | text`.
/// Per-file cursors advance monotonically (the merge preserves each
/// file's line order), so the whole export is one sequential pass per
/// file — O(total bytes), constant RAM.
pub fn export(
    tl: &Timeline,
    inputs: &[(&[u8], Encoding, usize, String)],
    out: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    use std::io::Write;
    let f = std::fs::File::create(out).map_err(|e| format!("Gagal membuat file gabungan: {}", e))?;
    let mut w = std::io::BufWriter::with_capacity(1 << 20, f);
    // (current line, byte of its start) per file.
    let mut cur: Vec<(u64, usize)> = inputs.iter().map(|(_, _, b, _)| (1u64, *b)).collect();
    let mut n = 0u64;
    for r in &tl.runs {
        if cancel.load(Ordering::Relaxed) {
            return Err(String::from("Dibatalkan."));
        }
        let fi = r.file as usize;
        let Some((data, enc, _, name)) = inputs.get(fi) else { continue };
        let wide = enc.is_wide();
        let le = *enc == Encoding::Utf16Le;
        let next_line = |pos: usize| -> (usize, usize) {
            if !wide {
                return match memchr::memchr(b'\n', &data[pos..]) {
                    Some(k) => (pos + k, pos + k + 1),
                    None => (data.len(), data.len()),
                };
            }
            let mut i = pos;
            while i + 1 < data.len() {
                if (le && data[i] == 0x0A && data[i + 1] == 0) || (!le && data[i] == 0 && data[i + 1] == 0x0A) {
                    return (i, i + 2);
                }
                i += 2;
            }
            (data.len(), data.len())
        };
        // Skip to the run's first line (only forward).
        while cur[fi].0 < r.start_line && cur[fi].1 < data.len() {
            cur[fi] = (cur[fi].0 + 1, next_line(cur[fi].1).1);
        }
        let ts = fmt_ms(r.ts);
        for _ in 0..r.count {
            if cur[fi].1 > data.len() {
                break;
            }
            let (e, nx) = next_line(cur[fi].1);
            let mut b = &data[cur[fi].1..e];
            if !wide && b.last() == Some(&b'\r') {
                b = &b[..b.len() - 1];
            }
            let text = super::decode::decode_bytes(b, *enc);
            writeln!(w, "{} | {}:{} | {}", ts, name, cur[fi].0, text).map_err(|e| format!("Gagal menulis: {}", e))?;
            cur[fi] = (cur[fi].0 + 1, nx);
            n += 1;
        }
    }
    w.flush().map_err(|e| format!("Gagal menulis: {}", e))?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_two_files_with_unstamped_lines() {
        let a = "2026-10-15 10:00:00.100 A1\n    at trace a1\n2026-10-15 10:00:02 A2\n2026-10-15 10:00:04 A3\n";
        let b = "header without stamp\n2026-10-15 10:00:01,500 B1\n2026-10-15 10:00:03 B2\n  cont B2\n";
        let no = AtomicBool::new(false);
        let tl = build(
            &[(a.as_bytes(), Encoding::Utf8, 0, "a".into()), (b.as_bytes(), Encoding::Utf8, 0, "b".into())],
            &no,
        )
        .unwrap();
        assert_eq!(tl.total, 8, "every line of every file, no cap");
        let order: Vec<(u16, u64)> = (0..tl.total).map(|r| tl.locate(r).unwrap()).collect();
        // header(b1) first (no stamp), A1+trace, B1, A2, B2+cont, A3.
        assert_eq!(order, vec![(1, 1), (0, 1), (0, 2), (1, 2), (0, 3), (1, 3), (1, 4), (0, 4)]);
        assert_eq!(tl.locate(8), None);
        // Time jump lands on the first row >= 10:00:02.
        let t = ts_ms(b"2026-10-15 10:00:02", Encoding::Utf8).unwrap();
        assert_eq!(tl.locate(tl.row_at_ts(t)), Some((0, 3)));
        assert_eq!(tl.row_of(1, 4), Some(6));
        assert_eq!(&fmt_ms(t), "2026-10-15 10:00:02.000");
        assert_eq!(tl.sources[0].ts_count, 3);
        // Export writes every row in merged order.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.txt");
        let n = export(
            &tl,
            &[(a.as_bytes(), Encoding::Utf8, 0, "a".into()), (b.as_bytes(), Encoding::Utf8, 0, "b".into())],
            &p,
            &no,
        )
        .unwrap();
        assert_eq!(n, 8);
        let out = std::fs::read_to_string(&p).unwrap();
        let files: Vec<&str> = out.lines().map(|l| l.split(" | ").nth(1).unwrap()).collect();
        assert_eq!(files, vec!["b:1", "a:1", "a:2", "b:2", "a:3", "b:3", "b:4", "a:4"]);
        assert!(out.lines().nth(2).unwrap().ends_with("    at trace a1"));
    }

    #[test]
    fn runs_compress_and_locate_large() {
        // File 0: 100k lines in one second; file 1: 10 lines later.
        let mut a = String::new();
        for i in 0..100_000 {
            a.push_str(&format!("2026-10-15 10:00:00 a{}\n", i));
        }
        let mut b = String::new();
        for i in 0..10 {
            b.push_str(&format!("2026-10-15 10:00:01 b{}\n", i));
        }
        let no = AtomicBool::new(false);
        let tl = build(
            &[(a.as_bytes(), Encoding::Utf8, 0, "a".into()), (b.as_bytes(), Encoding::Utf8, 0, "b".into())],
            &no,
        )
        .unwrap();
        assert_eq!(tl.runs.len(), 2, "same-second lines collapse into one run per file");
        assert_eq!(tl.locate(99_999), Some((0, 100_000)));
        assert_eq!(tl.locate(100_000), Some((1, 1)));
    }
}
