// English comments: complex-regex (fancy-regex) search worker.

use super::*;

/// Worker regex kompleks (fancy-regex backtracking): pindai sekuensial
/// per baris terdecode, batch 500 hit + progres byte, hormati `search_gen`
/// seperti worker literal. Hanya untuk pola yang ditolak mesin cepat;
/// pola biasa tetap di jalur rayon paralel (jangan perlambat fast path).
/// Mendukung semua encoding termasuk UTF-16 (decode per baris).
pub(crate) fn spawn_fancy_search(
    params: SearchJobParams,
    query: String,
    case_sensitive: bool,
    scope: Option<(u64, u64)>,
    seek_to: Option<(u64, u64)>,
    encoding: Encoding,
    bom_len: usize,
) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let SearchJobParams { path, generation, gen_shared, tx, cancel } = params;
        let mut fb = fancy_regex::RegexBuilder::new(&query);
        fb.case_insensitive(!case_sensitive);
        // Explicit default: pathological lines error instead of hanging.
        fb.backtrack_limit(1_000_000);
        let re = match fb.build() {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(SearchBatchMsg {
                    generation,
                    batch: Vec::new(),
                    done: true,
                    truncated: false,
                    error: Some(format!("Regex tidak valid: {}", e)),
                    scanned: 0,
                    total: 0,
                grand_total: 0,
                });
                return;
            }
        };
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                let _ = tx.send(SearchBatchMsg {
                    generation,
                    batch: Vec::new(),
                    done: true,
                    truncated: false,
                    error: Some(format!("Gagal membaca file: {}", e)),
                    scanned: 0,
                    total: 0,
                grand_total: 0,
                });
                return;
            }
        };
        let total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut reader = std::io::BufReader::with_capacity(1024 * 1024, file);
        // P0: required-literal prefilter — skip lines that cannot match
        // before decode + backtracking. Narrow: raw bytes (lossy decode
        // preserves ASCII). Wide: decoded text below (UTF-16 bytes can't
        // carry ASCII literals).
        let wide = encoding.is_wide();
        let pre =
            crate::engine::fancypre::FancyPrefilter::new(&query, case_sensitive);
        let mut line_no: u64 = 1;
        let mut byte_off: u64 = 0;
        let mut scanned: u64 = 0;
        let mut pending: Vec<Hit> = Vec::with_capacity(search::SEARCH_BATCH);
        let mut total_found: usize = 0;
        let mut grand_total: u64 = 0;
        let mut truncated = false;
        let mut buf: Vec<u8> = Vec::new();
        let mut first = true;
        if let Some((sb, sl)) = seek_to {
            use std::io::Seek;
            if reader.seek(std::io::SeekFrom::Start(sb)).is_ok() {
                byte_off = sb;
                scanned = sb;
                line_no = sl.max(1);
                first = sb == 0;
            }
        }
        loop {
            if job_stale(&gen_shared, generation, &cancel) {
                return;
            }
            buf.clear();
            let n = match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: Vec::new(),
                        done: true,
                        truncated,
                        error: Some(format!("Gagal membaca file: {}", e)),
                        scanned,
                        total,
                        grand_total,
                    });
                    return;
                }
            };
            let line_start = byte_off;
            byte_off += n as u64;
            scanned += n as u64;
            let mut lb = &buf[..];
            if lb.ends_with(b"\n") {
                lb = &lb[..lb.len() - 1];
            }
            if first {
                first = false;
                if bom_len > 0 && lb.len() >= bom_len {
                    lb = &lb[bom_len..];
                }
            }
            let mut bytes = lb;
            if !bytes.is_empty() && bytes[bytes.len() - 1] == b'\r' && !encoding.is_wide() {
                bytes = &bytes[..bytes.len() - 1];
            }
            if !wide && !pre.passes(bytes) {
                line_no += 1;
                continue;
            }
            // Cakupan byte: samakan dengan jalur cepat (filter by match byte).
            let text = crate::engine::decode::decode_bytes(bytes, encoding);
            if wide && !pre.passes(text.as_bytes()) {
                line_no += 1;
                continue;
            }
            // Bound backtracking work per line (display caps far lower;
            // copy/export stay full; misses past the cap documented).
            let ts: &str = {
                let cap = crate::engine::fancypre::FANCY_LINE_CAP;
                if text.len() > cap {
                    let mut i = cap;
                    while !text.is_char_boundary(i) {
                        i -= 1;
                    }
                    &text[..i]
                } else {
                    &text[..]
                }
            };
            let mut iter = re.find_iter(ts);
            // Backtrack meledak di baris ganas: lewati baris ini,
            // lanjutkan file (pekerja tak boleh hang).
            let mut line_done = false; // one hit per line
            while let Some(Ok(m)) = iter.next() {
                if line_done {
                    break;
                }
                let (s, e) = (m.start(), m.end());
                if e == s {
                    continue;
                }
                if let Some((ss, ee)) = scope {
                    let gp = line_start + s as u64;
                    if gp < ss || gp >= ee {
                        continue;
                    }
                }
                line_done = true;
                grand_total += 1;
                if total_found < search::effective_max_hits() {
                    pending.push(Hit {
                        line: line_no,
                        byte: line_start,
                        col_start: s as u32,
                        col_end: e as u32,
                    });
                    total_found += 1;
                    if pending.len() >= search::SEARCH_BATCH {
                        let b = std::mem::take(&mut pending);
                        let _ = tx.send(SearchBatchMsg {
                            generation,
                            batch: b,
                            done: false,
                            truncated: false,
                            error: None,
                            scanned,
                            total,
                            grand_total,
                        });
                    }
                } else if !truncated {
                    truncated = true;
                }
            }
            // Count-only tail: exact total continues, progress stays alive.
            if truncated && line_no.is_multiple_of(16384) {
                let _ = tx.send(SearchBatchMsg {
                    generation,
                    batch: Vec::new(),
                    done: false,
                    truncated: false,
                    error: None,
                    scanned,
                    total,
                    grand_total,
                });
            }
            line_no += 1;
        }
        if job_stale(&gen_shared, generation, &cancel) {
            return;
        }
        let _ = tx.send(SearchBatchMsg {
            generation,
            batch: std::mem::take(&mut pending),
            done: true,
            truncated,
            error: None,
            scanned: total,
            total,
            grand_total,
        });
    });
}
