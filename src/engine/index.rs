// English comments: sparse line index (checkpoints every 1024 lines or 64 KiB).

use std::path::Path;
use std::time::SystemTime;

use super::decode::Encoding;

pub const CHECKPOINT_LINES: u64 = 1024;
pub const CHECKPOINT_BYTES: u64 = 64 * 1024;
const SIDECAR_MAGIC: &str = "ASISIDX1";

/// Sparse index: checkpoints map line number (1-based) -> byte offset.
#[derive(Clone, Debug, Default)]
pub struct SparseIndex {
    /// Sorted by line number. First entry is always (1, bom_len) when non-empty.
    pub checkpoints: Vec<(u64, u64)>,
    pub total_lines: u64,
    pub total_bytes: u64,
    pub complete: bool,
    pub progress: f32,
}

impl SparseIndex {
    pub fn empty() -> Self {
        Self {
            checkpoints: Vec::new(),
            total_lines: 0,
            total_bytes: 0,
            complete: false,
            progress: 0.0,
        }
    }
}

/// Build a complete index synchronously (used by tests and small files).
/// `data` is the full mapped bytes, `bom_len` is skipped (line 1 starts there).
/// Narrow encodings over [`PARALLEL_MIN_BYTES`] go through the rayon
/// parallel path ([`build_parallel`]); everything else uses the scalar
/// core. Both share identical checkpoint/trailing-newline semantics.
pub fn build_full(data: &[u8], encoding: Encoding, bom_len: usize) -> SparseIndex {
    build_parallel(data, encoding, bom_len, None)
}

/// Minimum size for the rayon parallel index path. Below this the thread
/// fan-out costs more than it saves (unit tests still exercise the merge
/// logic via a single chunk).
pub const PARALLEL_MIN_BYTES: usize = 16 * 1024 * 1024;
/// Target bytes per rayon index chunk (clamped by CPU count).
pub const PARALLEL_CHUNK_TARGET: usize = 8 * 1024 * 1024;

/// Parallel narrow index over line-aligned chunks (rayon + SIMD memchr).
/// `progress(0.0..=1.0)` is invoked as chunks complete (any order); pass
/// `None` for a silent build. Wide encodings keep the scalar core (rare +
/// alignment-sensitive); small inputs skip fan-out.
pub fn build_parallel(
    data: &[u8],
    encoding: Encoding,
    bom_len: usize,
    progress: Option<&(dyn Fn(f32) + Sync)>,
) -> SparseIndex {
    let total_bytes = data.len() as u64;
    if data.is_empty() || (data.len() as u64) <= bom_len as u64 {
        return SparseIndex {
            checkpoints: Vec::new(),
            total_lines: 0,
            total_bytes,
            complete: true,
            progress: 1.0,
        };
    }
    if encoding.is_wide() || data.len() < PARALLEL_MIN_BYTES {
        return build_scalar(data, encoding, bom_len);
    }
    build_parallel_narrow(data, bom_len, progress)
}

/// Scalar core: the original single-threaded scan, kept for wide
/// encodings, small files, and as the parallel-path oracle in tests.
fn build_scalar(data: &[u8], encoding: Encoding, bom_len: usize) -> SparseIndex {
    let total_bytes = data.len() as u64;
    if data.is_empty() || (data.len() as u64) <= bom_len as u64 {
        return SparseIndex {
            checkpoints: Vec::new(),
            total_lines: 0,
            total_bytes,
            complete: true,
            progress: 1.0,
        };
    }
    let mut checkpoints = vec![(1u64, bom_len as u64)];
    let mut line: u64 = 1;
    let mut last_cp_line: u64 = 1;
    let mut last_cp_byte: u64 = bom_len as u64;

    if encoding.is_wide() {
        let le = encoding == Encoding::Utf16Le;
        let mut i = bom_len;
        // Align to even offset.
        if i % 2 == 1 {
            i += 1;
        }
        while i + 1 < data.len() {
            let is_nl = if le {
                data[i] == 0x0A && data[i + 1] == 0x00
            } else {
                data[i] == 0x00 && data[i + 1] == 0x0A
            };
            if is_nl {
                line += 1;
                let next = (i + 2) as u64;
                if line - last_cp_line >= CHECKPOINT_LINES || next - last_cp_byte >= CHECKPOINT_BYTES
                {
                    checkpoints.push((line, next));
                    last_cp_line = line;
                    last_cp_byte = next;
                }
            }
            i += 2;
        }
        // Count trailing line without newline: if last unit is not newline, line already counts.
        // If file ends with newline, the increment above created an empty trailing line
        // that has no bytes; drop it when its offset == total_bytes.
        if line > 1 {
            if let Some(&(_, b)) = checkpoints.last() {
                let _ = b;
            }
            let last_start = byte_offset_of_line_inner(data, &checkpoints, line, encoding, bom_len);
            if let Some(s) = last_start {
                if s >= total_bytes && ends_with_newline_wide(data, le) {
                    line -= 1;
                }
            }
        }
    } else {
        for r in memchr::memchr_iter(b'\n', &data[bom_len..]) {
            let pos = bom_len + r;
            line += 1;
            let next = (pos + 1) as u64;
            // Don't create a checkpoint for an empty trailing line past EOF;
            // it will be trimmed below.
            if (pos + 1) < data.len()
                && (line - last_cp_line >= CHECKPOINT_LINES
                    || next - last_cp_byte >= CHECKPOINT_BYTES)
            {
                checkpoints.push((line, next));
                last_cp_line = line;
                last_cp_byte = next;
            }
        }
        // Trim phantom trailing line when file ends with '\n'.
        if data.last() == Some(&b'\n') {
            line = line.saturating_sub(1);
        }
        if line == 0 {
            line = 0;
        }
    }

    // Empty file edge already handled; file with only BOM has 0 lines.
    let total_lines = if total_bytes as usize <= bom_len { 0 } else { line };

    SparseIndex {
        checkpoints,
        total_lines,
        total_bytes,
        complete: true,
        progress: 1.0,
    }
}

/// Split bytes into line-aligned chunks for rayon fan-out: chunk 0
/// starts at `bom_len`, later chunks start right after the next '\n'
/// at/after their raw split point, so every chunk holds whole lines.
/// Returns boundary offsets (len = chunks + 1). Shared by the parallel
/// indexer and the parallel CLI grep (one tested splitter, two users).
pub fn line_chunks(
    data: &[u8],
    bom_len: usize,
    target: usize,
    max_chunks: Option<usize>,
) -> Vec<usize> {
    let len = data.len();
    let ncpu = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 32);
    let cap = max_chunks.unwrap_or(ncpu * 4).max(1);
    let nchunks = ((len / target.max(1)).max(1)).min(cap);
    let mut bounds = Vec::with_capacity(nchunks + 1);
    bounds.push(bom_len.min(len));
    for i in 1..nchunks {
        let raw = (len as u64 * i as u64 / nchunks as u64) as usize;
        let raw = raw.max(bom_len).min(len);
        let next = memchr::memchr(b'\n', &data[raw..])
            .map(|r| raw + r + 1)
            .unwrap_or(len);
        bounds.push(next);
    }
    bounds.push(len);
    bounds
}

/// Rayon parallel narrow index. Chunk boundaries snap to line starts so
/// every chunk holds whole lines; per-chunk relative checkpoints merge by
/// prefix-summed line bases. The checkpoint rule (1024 lines / 64 KiB) and
/// the trailing-newline trim match [`build_scalar`] exactly.
fn build_parallel_narrow(
    data: &[u8],
    bom_len: usize,
    progress: Option<&(dyn Fn(f32) + Sync)>,
) -> SparseIndex {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let len = data.len();
    let total_bytes = len as u64;
    let bounds = line_chunks(data, bom_len, PARALLEL_CHUNK_TARGET, None);
    let nchunks = bounds.len().saturating_sub(1).max(1);

    let done = AtomicUsize::new(0);
    // Per chunk: (newline count, relative checkpoints (rel_line, byte)).
    let parts: Vec<(u64, Vec<(u64, u64)>)> = (0..nchunks)
        .into_par_iter()
        .map(|i| {
            let (s, e) = (bounds[i], bounds[i + 1]);
            let mut cps: Vec<(u64, u64)> = Vec::new();
            if s >= e {
                if let Some(p) = &progress {
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    p((d as f32 / nchunks as f32).clamp(0.0, 1.0));
                }
                return (0u64, cps);
            }
            let mut rel: u64 = 1;
            let mut last_cp_line: u64 = 1;
            let mut last_cp_byte: u64 = s as u64;
            let mut nls: u64 = 0;
            for r in memchr::memchr_iter(b'\n', &data[s..e]) {
                let abs_next = (s + r + 1) as u64;
                rel += 1;
                nls += 1;
                // Same rule as scalar (which also refuses offsets == len).
                if abs_next < len as u64
                    && (rel - last_cp_line >= CHECKPOINT_LINES
                        || abs_next - last_cp_byte >= CHECKPOINT_BYTES)
                {
                    cps.push((rel, abs_next));
                    last_cp_line = rel;
                    last_cp_byte = abs_next;
                }
            }
            if let Some(p) = &progress {
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                p((d as f32 / nchunks as f32).clamp(0.0, 1.0));
            }
            (nls, cps)
        })
        .collect();
    if let Some(p) = &progress {
        p(1.0);
    }

    // Merge: prefix-sum line bases, adjust relative lines, dedupe
    // boundary-equal offsets. First entry is always (1, bom_len).
    let mut checkpoints = vec![(1u64, bom_len as u64)];
    let mut base: u64 = 1;
    let mut total_nl: u64 = 0;
    for (nls, cps) in &parts {
        for (rel, byte) in cps {
            let gline = base + rel - 1;
            if *byte > checkpoints.last().map(|&(_, b)| b).unwrap_or(0) {
                checkpoints.push((gline, *byte));
            }
        }
        base += *nls;
        total_nl += *nls;
    }
    // Lines = newlines, plus the unterminated tail line when the file
    // does not end with '\n' (scalar parity: "a\nb\n"->2, "a\nb"->2).
    let total_lines = if data.last() == Some(&b'\n') {
        total_nl
    } else {
        total_nl + 1
    };

    SparseIndex {
        checkpoints,
        total_lines,
        total_bytes,
        complete: true,
        progress: 1.0,
    }
}

/// Streaming index progress: (new checkpoints, lines so far, progress 0..1).
pub type ProgressFn<'a> = dyn FnMut(&[(u64, u64)], u64, f32) + 'a;

/// Target bytes per chunk for the streaming (GUI) index build.
pub const STREAM_CHUNK: usize = 16 * 1024 * 1024;

/// Newlines + relative checkpoints of one line-aligned narrow chunk.
/// The chunk start itself is recorded as checkpoint (rel line 1): it is a
/// true line start, so lookups never scan across a chunk boundary.
fn scan_chunk_narrow(data: &[u8], s: usize, e: usize) -> (u64, Vec<(u64, u64)>) {
    let len = data.len() as u64;
    let mut cps: Vec<(u64, u64)> = Vec::new();
    if (s as u64) < len {
        cps.push((1, s as u64));
    }
    let mut rel: u64 = 1;
    let mut last_cp_line: u64 = 1;
    let mut last_cp_byte: u64 = s as u64;
    let mut nls: u64 = 0;
    for r in memchr::memchr_iter(b'\n', &data[s..e]) {
        let abs_next = (s + r + 1) as u64;
        rel += 1;
        nls += 1;
        if abs_next < len
            && (rel - last_cp_line >= CHECKPOINT_LINES || abs_next - last_cp_byte >= CHECKPOINT_BYTES)
        {
            cps.push((rel, abs_next));
            last_cp_line = rel;
            last_cp_byte = abs_next;
        }
    }
    (nls, cps)
}

/// Streaming index build for the GUI: parallel (rayon) over line-aligned
/// chunks that workers pull in file order, merged in order on the calling
/// thread. `on_progress(new_checkpoints, lines_so_far, progress)` receives
/// only the checkpoints added since the previous call (no full clones),
/// at most every ~50 ms. Returns None when `should_stop` fired.
/// Wide encodings run a sequential memchr scan with the same callbacks.
pub fn build_streaming(
    data: &[u8],
    encoding: Encoding,
    bom_len: usize,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &mut ProgressFn,
) -> Option<SparseIndex> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let len = data.len();
    if len <= bom_len {
        return Some(SparseIndex {
            checkpoints: Vec::new(),
            total_lines: 0,
            total_bytes: len as u64,
            complete: true,
            progress: 1.0,
        });
    }
    if encoding.is_wide() {
        return build_wide_streaming(data, encoding == Encoding::Utf16Le, bom_len, should_stop, on_progress);
    }
    let mut bounds = vec![bom_len];
    let mut pos = bom_len;
    loop {
        let raw = pos + STREAM_CHUNK;
        if raw >= len {
            break;
        }
        let next = memchr::memchr(b'\n', &data[raw..]).map(|r| raw + r + 1).unwrap_or(len);
        if next >= len {
            break;
        }
        bounds.push(next);
        pos = next;
    }
    bounds.push(len);
    let n = bounds.len() - 1;

    let next_chunk = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let mut checkpoints: Vec<(u64, u64)> = vec![(1, bom_len as u64)];
    let mut base: u64 = 1;
    let mut total_nl: u64 = 0;
    let mut merged = 0usize;
    std::thread::scope(|sc| {
        let (tx, rx) = std::sync::mpsc::channel::<(usize, u64, Vec<(u64, u64)>)>();
        let bounds = &bounds;
        let next_chunk = &next_chunk;
        let stop = &stop;
        sc.spawn(move || {
            let workers = rayon::current_num_threads().max(1);
            (0..workers).into_par_iter().for_each(|_| loop {
                if stop.load(Ordering::Relaxed) || should_stop() {
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
                let i = next_chunk.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    return;
                }
                let (nls, cps) = scan_chunk_narrow(data, bounds[i], bounds[i + 1]);
                if tx.send((i, nls, cps)).is_err() {
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
            });
            drop(tx);
        });
        let mut parked: std::collections::BTreeMap<usize, (u64, Vec<(u64, u64)>)> =
            std::collections::BTreeMap::new();
        let mut sent_upto = 0usize;
        let mut last = Instant::now();
        for (i, nls, cps) in rx.iter() {
            if should_stop() {
                stop.store(true, Ordering::Relaxed);
                break;
            }
            parked.insert(i, (nls, cps));
            while let Some((nls, cps)) = parked.remove(&merged) {
                for (rel, byte) in cps {
                    let gline = base + rel - 1;
                    if byte > checkpoints.last().map(|&(_, b)| b).unwrap_or(0) {
                        checkpoints.push((gline, byte));
                    }
                }
                base += nls;
                total_nl += nls;
                merged += 1;
            }
            if last.elapsed() >= Duration::from_millis(50) {
                let done_bytes = bounds[merged] as f32;
                on_progress(&checkpoints[sent_upto..], base, (done_bytes / len as f32).clamp(0.0, 1.0));
                sent_upto = checkpoints.len();
                last = Instant::now();
            }
        }
        drop(rx);
    });
    if merged < n || should_stop() {
        return None;
    }
    let total_lines = if data.last() == Some(&b'\n') { total_nl } else { total_nl + 1 };
    Some(SparseIndex {
        checkpoints,
        total_lines,
        total_bytes: len as u64,
        complete: true,
        progress: 1.0,
    })
}

/// Sequential UTF-16 index (memchr on the 0x0A byte, then unit-alignment +
/// pair check). Same checkpoint rule and progress callback as the narrow path.
fn build_wide_streaming(
    data: &[u8],
    le: bool,
    bom_len: usize,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &mut ProgressFn,
) -> Option<SparseIndex> {
    use std::time::{Duration, Instant};
    let len = data.len();
    let mut checkpoints: Vec<(u64, u64)> = vec![(1, bom_len as u64)];
    let mut line: u64 = 1;
    let mut last_cp = (1u64, bom_len as u64);
    let mut sent_upto = 0usize;
    let mut last = Instant::now();
    let mut ends_nl = false;
    for (k, abs) in memchr::memchr_iter(0x0A, &data[bom_len..]).map(|r| bom_len + r).enumerate() {
        // Unit start of this newline (LE: 0A 00 at even offset; BE: 00 0A).
        let (unit, ok) = if le {
            (abs, (abs - bom_len).is_multiple_of(2) && abs + 1 < len && data[abs + 1] == 0)
        } else {
            let u = abs.wrapping_sub(1);
            (u, abs > bom_len && (u - bom_len).is_multiple_of(2) && data[u] == 0)
        };
        if !ok {
            continue;
        }
        let next = (unit + 2) as u64;
        line += 1;
        ends_nl = next >= len as u64;
        if next < len as u64
            && (line - last_cp.0 >= CHECKPOINT_LINES || next - last_cp.1 >= CHECKPOINT_BYTES)
        {
            checkpoints.push((line, next));
            last_cp = (line, next);
        }
        if k % 65536 == 0 {
            if should_stop() {
                return None;
            }
            if last.elapsed() >= Duration::from_millis(50) {
                on_progress(&checkpoints[sent_upto..], line, (unit as f32 / len as f32).clamp(0.0, 1.0));
                sent_upto = checkpoints.len();
                last = Instant::now();
            }
        }
    }
    let total_lines = if ends_nl { line - 1 } else { line };
    Some(SparseIndex {
        checkpoints,
        total_lines,
        total_bytes: len as u64,
        complete: true,
        progress: 1.0,
    })
}

fn ends_with_newline_wide(data: &[u8], le: bool) -> bool {
    if data.len() < 2 {
        return false;
    }
    let n = data.len();
    if le {
        data[n - 2] == 0x0A && data[n - 1] == 0x00
    } else {
        data[n - 2] == 0x00 && data[n - 1] == 0x0A
    }
}

/// Binary search checkpoints for the greatest entry with line <= target.
pub fn checkpoint_lookup(checkpoints: &[(u64, u64)], target_line: u64) -> Option<(u64, u64)> {
    if checkpoints.is_empty() || target_line < 1 {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = checkpoints.len();
    let mut best: Option<(u64, u64)> = None;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (l, b) = checkpoints[mid];
        if l <= target_line {
            best = Some((l, b));
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    best
}

fn byte_offset_of_line_inner(
    data: &[u8],
    checkpoints: &[(u64, u64)],
    target: u64,
    encoding: Encoding,
    bom_len: usize,
) -> Option<u64> {
    if target < 1 {
        return None;
    }
    let (mut line, mut byte) = checkpoint_lookup(checkpoints, target).unwrap_or((1, bom_len as u64));
    if line == target {
        return Some(byte);
    }
    if encoding.is_wide() {
        let le = encoding == Encoding::Utf16Le;
        let mut i = byte as usize;
        if i % 2 == 1 {
            i += 1;
        }
        while i + 1 < data.len() {
            let is_nl = if le {
                data[i] == 0x0A && data[i + 1] == 0x00
            } else {
                data[i] == 0x00 && data[i + 1] == 0x0A
            };
            if is_nl {
                line += 1;
                byte = (i + 2) as u64;
                if line == target {
                    return Some(byte);
                }
            }
            i += 2;
        }
        None
    } else {
        let from = (byte as usize).min(data.len());
        for r in memchr::memchr_iter(b'\n', &data[from..]) {
            line += 1;
            byte = (from + r + 1) as u64;
            if line == target {
                // Past EOF means no such line.
                if (byte as usize) >= data.len() {
                    return None;
                }
                return Some(byte);
            }
        }
        None
    }
}

/// Public: byte offset of 1-based line number, or None if out of range.
pub fn byte_offset_of_line(
    data: &[u8],
    checkpoints: &[(u64, u64)],
    target: u64,
    encoding: Encoding,
    bom_len: usize,
) -> Option<u64> {
    if data.is_empty() {
        return None;
    }
    if target < 1 {
        return None;
    }
    // Fast path for line 1.
    if target == 1 {
        if (bom_len as u64) < data.len() as u64 {
            return Some(bom_len as u64);
        }
        return None;
    }
    byte_offset_of_line_inner(data, checkpoints, target, encoding, bom_len)
}

/// End offset (exclusive, without \n but including \r) of line starting at `start`.
pub fn line_end_offset(data: &[u8], start: u64, encoding: Encoding) -> u64 {
    let s = start as usize;
    if s >= data.len() {
        return start;
    }
    if encoding.is_wide() {
        let le = encoding == Encoding::Utf16Le;
        let mut i = s;
        if i % 2 == 1 {
            i += 1;
        }
        while i + 1 < data.len() {
            let is_nl = if le {
                data[i] == 0x0A && data[i + 1] == 0x00
            } else {
                data[i] == 0x00 && data[i + 1] == 0x0A
            };
            if is_nl {
                return i as u64;
            }
            i += 2;
        }
        data.len() as u64
    } else {
        memchr::memchr(b'\n', &data[s..])
            .map(|r| (s + r) as u64)
            .unwrap_or(data.len() as u64)
    }
}

/// Like [`line_end_offset`] but never scans past `start + max_scan`
/// (display path: a 100 MB line costs a bounded scan, not 100 MB/frame).
/// Returns (end, reached_true_end).
pub fn line_end_bounded(data: &[u8], start: u64, encoding: Encoding, max_scan: usize) -> (u64, bool) {
    let s = (start as usize).min(data.len());
    if encoding.is_wide() {
        let lim = s.saturating_add(max_scan).min(data.len());
        let e = line_end_offset(&data[..lim], start, encoding);
        let true_end = (e as usize) < lim || lim == data.len();
        return (e, true_end);
    }
    let lim = s.saturating_add(max_scan).min(data.len());
    match memchr::memchr(b'\n', &data[s..lim]) {
        Some(r) => ((s + r) as u64, true),
        None => (lim as u64, lim == data.len()),
    }
}

/// Byte range (start, end) for a 1-based line, end excludes \n. Returns None if missing.
pub fn line_byte_range(
    data: &[u8],
    checkpoints: &[(u64, u64)],
    line: u64,
    encoding: Encoding,
    bom_len: usize,
) -> Option<(u64, u64)> {
    let start = byte_offset_of_line(data, checkpoints, line, encoding, bom_len)?;
    let end = line_end_offset(data, start, encoding);
    Some((start, end))
}

/// Snap an arbitrary byte position to its line start.
pub fn snap_to_line_start(data: &[u8], pos: u64, encoding: Encoding, bom_len: usize) -> u64 {
    let mut p = (pos as usize).min(data.len());
    let start = bom_len.min(data.len());
    if p <= start {
        return start as u64;
    }
    if !encoding.is_wide() {
        p = match memchr::memrchr(b'\n', &data[start..p]) {
            Some(r) => start + r + 1,
            None => start,
        };
        p as u64
    } else {
        let le = encoding == Encoding::Utf16Le;
        // Align down to unit boundary relative to bom_len parity.
        // Scan backwards unit by unit for newline.
        let mut i = p;
        if (i as isize - bom_len as isize) % 2 != 0 && i > start {
            i -= 1;
        }
        while i > start {
            if i + 1 < data.len() + 2 {
                let is_nl = if i >= 2 {
                    let q = i - 2;
                    if q + 1 < data.len() {
                        if le {
                            data[q] == 0x0A && data[q + 1] == 0x00
                        } else {
                            data[q] == 0x00 && data[q + 1] == 0x0A
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if is_nl {
                    break;
                }
            }
            if i < 2 {
                break;
            }
            i -= 2;
        }
        (i.max(start)) as u64
    }
}

/// Approximate byte for a scrollbar percent before index completes.
pub fn goto_percent_byte(size: u64, percent: f64, bom_len: usize) -> u64 {
    if size <= bom_len as u64 {
        return bom_len as u64;
    }
    let p = percent.clamp(0.0, 100.0) / 100.0;
    bom_len as u64 + (((size - bom_len as u64) as f64) * p) as u64
}

// ---------- sidecar ----------

fn mtime_key(mtime: Option<SystemTime>) -> (u64, u32) {
    if let Some(t) = mtime {
        match t.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => (d.as_secs(), d.subsec_nanos()),
            Err(_) => (0, 0),
        }
    } else {
        (0, 0)
    }
}

/// Persist sidecar when index completes. Plain text, deletable by user.
pub fn save_sidecar(
    sidecar: &Path,
    index: &SparseIndex,
    size: u64,
    mtime: Option<SystemTime>,
) -> std::io::Result<()> {
    save_sidecar_enc(sidecar, index, size, mtime, false)
}

/// Sidecar magic per newline width: narrow encodings share checkpoints,
/// UTF-16 does not (a narrow sidecar must never load for a wide view).
fn sidecar_magic(wide: bool) -> &'static str {
    if wide {
        SIDECAR_MAGIC_WIDE
    } else {
        SIDECAR_MAGIC
    }
}

const SIDECAR_MAGIC_WIDE: &str = "ASISIDXW";

pub fn save_sidecar_enc(
    sidecar: &Path,
    index: &SparseIndex,
    size: u64,
    mtime: Option<SystemTime>,
    wide: bool,
) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let (s, n) = mtime_key(mtime);
    let mut out = String::new();
    let _ = writeln!(out, "{}", sidecar_magic(wide));
    let _ = writeln!(out, "{} {} {}", size, s, n);
    let _ = writeln!(out, "{} {}", index.total_lines, index.total_bytes);
    for (l, b) in &index.checkpoints {
        let _ = writeln!(out, "{} {}", l, b);
    }
    // Atomic: write a temp file then rename (a torn write never loads).
    let tmp = sidecar.with_extension("asisidx.tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, sidecar).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Load sidecar only if size+mtime match. Returns None on any mismatch.
pub fn load_sidecar(sidecar: &Path, size: u64, mtime: Option<SystemTime>) -> Option<SparseIndex> {
    load_sidecar_enc(sidecar, size, mtime, false)
}

pub fn load_sidecar_enc(
    sidecar: &Path,
    size: u64,
    mtime: Option<SystemTime>,
    wide: bool,
) -> Option<SparseIndex> {
    let text = std::fs::read_to_string(sidecar).ok()?;
    let mut lines = text.lines();
    if lines.next()? != sidecar_magic(wide) {
        return None;
    }
    let header: Vec<&str> = lines.next()?.split_whitespace().collect();
    if header.len() != 3 {
        return None;
    }
    let fsize: u64 = header[0].parse().ok()?;
    let fsec: u64 = header[1].parse().ok()?;
    let fnano: u32 = header[2].parse().ok()?;
    let (cs, cn) = mtime_key(mtime);
    if fsize != size || fsec != cs || fnano != cn {
        return None;
    }
    let counts: Vec<&str> = lines.next()?.split_whitespace().collect();
    if counts.len() != 2 {
        return None;
    }
    let total_lines: u64 = counts[0].parse().ok()?;
    let total_bytes: u64 = counts[1].parse().ok()?;
    let mut checkpoints = Vec::new();
    for l in lines {
        if l.trim().is_empty() {
            continue;
        }
        let p: Vec<&str> = l.split_whitespace().collect();
        if p.len() != 2 {
            return None;
        }
        checkpoints.push((p[0].parse().ok()?, p[1].parse().ok()?));
    }
    Some(SparseIndex {
        checkpoints,
        total_lines,
        total_bytes,
        complete: true,
        progress: 1.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_lf_and_crlf() {
        let data = b"a\nb\r\nc";
        let idx = build_full(data, Encoding::Utf8, 0);
        assert_eq!(idx.total_lines, 3);
        assert_eq!(line_byte_range(data, &idx.checkpoints, 1, Encoding::Utf8, 0), Some((0, 1)));
        assert_eq!(line_byte_range(data, &idx.checkpoints, 2, Encoding::Utf8, 0), Some((2, 4)));
        assert_eq!(line_byte_range(data, &idx.checkpoints, 3, Encoding::Utf8, 0), Some((5, 6)));
    }

    #[test]
    fn final_line_without_newline_and_trailing_newline() {
        let a = build_full(b"a\nb\n", Encoding::Utf8, 0);
        assert_eq!(a.total_lines, 2);
        let b = build_full(b"a\nb", Encoding::Utf8, 0);
        assert_eq!(b.total_lines, 2);
        let c = build_full(b"", Encoding::Utf8, 0);
        assert_eq!(c.total_lines, 0);
    }

    #[test]
    fn checkpoint_lookup_binary_search() {
        let cps = vec![(1, 0), (1025, 70000), (2049, 140000)];
        assert_eq!(checkpoint_lookup(&cps, 1), Some((1, 0)));
        assert_eq!(checkpoint_lookup(&cps, 1500), Some((1025, 70000)));
        assert_eq!(checkpoint_lookup(&cps, 3000), Some((2049, 140000)));
        assert_eq!(checkpoint_lookup(&cps, 0), None);
    }

    #[test]
    fn goto_line_via_checkpoints() {        let mut data = Vec::new();
        for i in 0..5000 {
            data.extend_from_slice(format!("line {}\n", i).as_bytes());
        }
        let idx = build_full(&data, Encoding::Utf8, 0);
        assert!(idx.total_lines == 5000);
        assert!(!idx.checkpoints.is_empty());
        // line 2500 must resolve and start with expected text
        let (s, e) = line_byte_range(&data, &idx.checkpoints, 2500, Encoding::Utf8, 0).unwrap();
        assert!(data[s as usize..e as usize].starts_with(b"line 2499"));
    }

    /// Parallel narrow index must match the scalar core exactly: totals,
    /// checkpoints, and byte resolution of sampled lines.
    #[test]
    fn parallel_matches_scalar_oracle() {
        fn check(data: &[u8], bom: usize) {
            let a = build_scalar(data, Encoding::Utf8, bom);
            let b = build_parallel(data, Encoding::Utf8, bom, None);
            assert_eq!(a.total_lines, b.total_lines, "lines len={}", data.len());
            assert_eq!(a.total_bytes, b.total_bytes);
            assert_eq!(a.checkpoints, b.checkpoints, "cps len={}", data.len());
            // Every checkpoint line must resolve to its recorded offset.
            for (l, off) in &b.checkpoints {
                let got = byte_offset_of_line(data, &b.checkpoints, *l, Encoding::Utf8, bom);
                assert_eq!(got, Some(*off), "line {}", l);
            }
            // Spot-check first/middle/last line ranges.
            if b.total_lines > 0 {
                for l in [1, b.total_lines / 2 + 1, b.total_lines] {
                    let (s, e) = line_byte_range(data, &b.checkpoints, l, Encoding::Utf8, bom)
                        .unwrap_or_else(|| panic!("range {}", l));
                    assert!(s <= e && (e as usize) <= data.len());
                }
            }
        }
        check(b"", 0);
        check(b"\n", 0);
        check(b"a\nb\n", 0);
        check(b"a\nb", 0);
        check(b"no trailing", 0);
        // Mixed lengths incl. empty lines and a giant line.
        let mut v = Vec::new();
        for i in 0..3000u64 {
            if i == 1500 {
                v.extend(vec![b'x'; 200_000]);
                v.push(b'\n');
            } else if i % 7 == 0 {
                v.push(b'\n');
            } else {
                v.extend_from_slice(format!("baris {} pad pad\n", i).as_bytes());
            }
        }
        check(&v, 0);
        // Multi-MB fixture to force the real parallel fan-out.
        let mut big = Vec::with_capacity(3 * 1024 * 1024);
        for i in 0..60_000u64 {
            big.extend_from_slice(format!("2026-09-04 INFO id={:08} ok\n", i).as_bytes());
        }
        // Below PARALLEL_MIN_BYTES this still runs build_parallel's
        // dispatch; force the narrow parallel core directly for merge
        // coverage regardless of CPU count.
        let a = build_scalar(&big, Encoding::Utf8, 0);
        let b = build_parallel_narrow(&big, 0, None);
        assert_eq!(a.total_lines, b.total_lines);
        assert_eq!(a.checkpoints, b.checkpoints);
        check(&big, 0);
    }

    /// Streaming GUI index: same totals as the scalar oracle, every
    /// checkpoint resolves to a true line start, deltas rebuild the list.
    #[test]
    fn streaming_matches_scalar_totals() {
        fn check(data: &[u8], enc: Encoding, bom: usize) {
            let oracle = build_scalar(data, enc, bom);
            let mut seen: Vec<(u64, u64)> = Vec::new();
            let got = build_streaming(data, enc, bom, &|| false, &mut |d, _, _| seen.extend_from_slice(d))
                .expect("not cancelled");
            assert_eq!(got.total_lines, oracle.total_lines, "len={} enc={:?}", data.len(), enc);
            assert!(got.checkpoints.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
            for &(l, b) in &got.checkpoints {
                assert_eq!(byte_offset_of_line(data, &oracle.checkpoints, l, enc, bom), Some(b), "line {}", l);
            }
            // Deltas are a prefix of the final list.
            assert_eq!(&got.checkpoints[..seen.len()], &seen[..]);
        }
        for d in [&b""[..], b"\n", b"a\nb\n", b"a\nb", b"x"] {
            check(d, Encoding::Utf8, 0);
        }
        let mut big = Vec::new();
        for i in 0..800_000u64 {
            big.extend_from_slice(format!("2026-10-15 INFO id={} {}\n", i, "p".repeat((i % 90) as usize)).as_bytes());
        }
        big.extend_from_slice(b"tail no newline");
        assert!(big.len() > STREAM_CHUNK * 2);
        check(&big, Encoding::Utf8, 0);
        // UTF-16 LE/BE with BOM, incl. chars whose bytes contain 0x0A.
        for le in [true, false] {
            let mut w: Vec<u8> = if le { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
            for i in 0..5000 {
                let s = format!("baris {} \u{010A}\u{0A0A} ok\r\n", i);
                for u in s.encode_utf16() {
                    let b = if le { u.to_le_bytes() } else { u.to_be_bytes() };
                    w.extend_from_slice(&b);
                }
            }
            let enc = if le { Encoding::Utf16Le } else { Encoding::Utf16Be };
            let got = build_streaming(&w, enc, 2, &|| false, &mut |_, _, _| {}).unwrap();
            assert_eq!(got.total_lines, 5000);
            for &(l, b) in &got.checkpoints {
                assert_eq!(byte_offset_of_line(&w, &got.checkpoints[..1], l, enc, 2), Some(b));
            }
        }
        // Cancellation returns None.
        assert!(build_streaming(&big, Encoding::Utf8, 0, &|| true, &mut |_, _, _| {}).is_none());
    }
}
