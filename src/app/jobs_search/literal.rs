// English comments: literal / fast-regex / Aho-Corasick search worker (parallel, streaming).

use super::*;

/// Pindai satu chunk biner utuh menggunakan pencocok (AC, Finder, atau Regex) dan hitung offset baris/kolom.
/// ONE hit per matching LINE (klogg/grep semantics: the first match on the
/// line is stored; inline highlight re-finds every occurrence on screen).
/// Returns (stored hits, exact in-scope matching-line total): past the
/// display cap the scan continues count-only (no Hit allocation), so one
/// pass yields both the first-N display set and the exact grand total.
#[allow(clippy::too_many_arguments)]
fn search_chunk_bytes(
    chunk_bytes: &[u8],
    base_byte: u64,
    start_line: u64,
    finder: Option<&memchr::memmem::Finder>,
    needle_len: usize,
    re: Option<&regex::bytes::Regex>,
    ac: Option<&aho_corasick::AhoCorasick>,
    _case_sensitive: bool,
    scope: Option<(u64, u64)>,
    store_limit: usize,
) -> (Vec<Hit>, u64) {
    if let Some(ac) = ac {
        line_hits(chunk_bytes, base_byte, start_line, ac.find_iter(chunk_bytes).map(|m| (m.start(), m.end())), scope, store_limit)
    } else if let Some(finder) = finder {
        line_hits(chunk_bytes, base_byte, start_line, finder.find_iter(chunk_bytes).map(|m| (m, m + needle_len)), scope, store_limit)
    } else if let Some(re) = re {
        line_hits(chunk_bytes, base_byte, start_line, re.find_iter(chunk_bytes).map(|m| (m.start(), m.end())), scope, store_limit)
    } else {
        (Vec::new(), 0)
    }
}

/// Map ascending match spans to one Hit per line (incremental line math:
/// one memchr pass over the gaps, O(1) per match).
fn line_hits(
    chunk: &[u8],
    base_byte: u64,
    start_line: u64,
    matches: impl Iterator<Item = (usize, usize)>,
    scope: Option<(u64, u64)>,
    store_limit: usize,
) -> (Vec<Hit>, u64) {
    let mut hits = Vec::new();
    let mut total: u64 = 0;
    let mut prev_s = 0usize;
    let mut prev_line = start_line;
    let mut prev_ls = 0usize;
    let mut last_line: Option<u64> = None;
    for (s, e) in matches {
        if e == s {
            continue;
        }
        if let Some((ss, ee)) = scope {
            let gp = base_byte + s as u64;
            if gp < ss || gp >= ee {
                continue;
            }
        }
        let gap = &chunk[prev_s..s];
        let mut nl = 0u64;
        let mut last_nl = 0usize;
        for i in memchr::memchr_iter(b'\n', gap) {
            nl += 1;
            last_nl = i;
        }
        let (gline, ls) = if nl == 0 { (prev_line, prev_ls) } else { (prev_line + nl, prev_s + last_nl + 1) };
        prev_s = s;
        prev_line = gline;
        prev_ls = ls;
        if last_line == Some(gline) {
            continue; // one hit per line
        }
        last_line = Some(gline);
        total += 1;
        if hits.len() >= store_limit {
            continue; // count-only past the cap
        }
        let line_end = memchr::memchr(b'\n', &chunk[s..]).map(|k| s + k).unwrap_or(chunk.len());
        hits.push(Hit {
            line: gline,
            byte: base_byte + ls as u64,
            col_start: s.saturating_sub(ls) as u32,
            col_end: e.min(line_end).saturating_sub(ls) as u32,
        });
    }
    (hits, total)
}

/// 8 args (clippy:too_many_arguments allowed): the worker needs the full
/// search context and every caller passes plain values (no builder needed).
/// P0-4: scan satu chunk UTF-16 (berbatas baris penuh). Setiap baris
/// di-decode ke UTF-8 lalu di-scan dengan matcher teks â€” nomor baris dan
/// kolom konsisten dengan jalur byte-oriented.
#[allow(clippy::too_many_arguments)]
fn scan_wide_chunk(
    chunk_bytes: &[u8],
    base_byte: u64,
    start_line: u64,
    encoding: Encoding,
    bom_len: usize,
    first_chunk: bool,
    finder: Option<&memchr::memmem::Finder>,
    needle_len: usize,
    re: Option<&regex::bytes::Regex>,
    ac: Option<&aho_corasick::AhoCorasick>,
    case_sensitive: bool,
    scope: Option<(u64, u64)>,
    store_limit: usize,
) -> (Vec<Hit>, u64) {
    let le = encoding == Encoding::Utf16Le;
    let mut hits = Vec::new();
    let mut total: u64 = 0;
    let mut line_no = start_line;
    let mut i = 0usize;
    if first_chunk && bom_len > 0 && chunk_bytes.len() >= bom_len {
        i = bom_len;
    }
    while i < chunk_bytes.len() {
        let line_end = find_nl_wide(chunk_bytes, i, le).unwrap_or(chunk_bytes.len());
        let mut body_end = line_end;
        // Strip wide CR (0D 00 / 00 0D) sebelum newline bila ada.
        if body_end >= 2 && body_end - 2 >= i {
            let (c1, c2) = if le { (0x0Du8, 0x00u8) } else { (0x00u8, 0x0Du8) };
            if chunk_bytes[body_end - 2] == c1 && chunk_bytes[body_end - 1] == c2 {
                body_end -= 2;
            }
        }
        if body_end > i {
            let body = &chunk_bytes[i..body_end];
            let text = crate::engine::decode::decode_bytes(body, encoding);
            let ts: &str = &text;
            // One hit per line: the first in-scope match counts + stores.
            let mut line_done = false;
            let mut scan_one = |s: usize, e: usize, hits: &mut Vec<Hit>, total: &mut u64| {
                if e == s || line_done {
                    return;
                }
                if let Some((ss, ee)) = scope {
                    let gp = base_byte + i as u64 + s as u64;
                    if gp < ss || gp >= ee {
                        return;
                    }
                }
                line_done = true;
                *total += 1;
                if hits.len() >= store_limit {
                    return; // count-only past the cap
                }
                hits.push(Hit {
                    line: line_no,
                    byte: base_byte + i as u64,
                    col_start: s as u32,
                    col_end: e as u32,
                });
            };
            if let Some(f) = finder {
                if case_sensitive {
                    for m in f.find_iter(ts.as_bytes()) {
                        scan_one(m, m + needle_len, &mut hits, &mut total);
                    }
                } else {
                    // Full-Unicode CI: fold kedua sisi, scan memchr.
                    let hay = ts.to_lowercase();
                    let nl = String::from_utf8_lossy(f.needle()).to_lowercase();
                    let mut from = 0usize;
                    while let Some(rel) = find_sub_ci(&hay, &nl, from) {
                        scan_one(rel, rel + nl.len(), &mut hits, &mut total);
                        from = rel + nl.len().max(1);
                    }
                }
            } else if let Some(re) = re {
                for m in re.find_iter(ts.as_bytes()) {
                    scan_one(m.start(), m.end(), &mut hits, &mut total);
                }
            } else if let Some(ac) = ac {
                for m in ac.find_iter(ts.as_bytes()) {
                    scan_one(m.start(), m.end(), &mut hits, &mut total);
                }
            }
        }
        if line_end + 2 <= chunk_bytes.len() {
            i = line_end + 2;
        } else {
            i = chunk_bytes.len();
        }
        line_no += 1;
    }
    (hits, total)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_search(
    params: SearchJobParams,
    query: String,
    regex_on: bool,
    case_sensitive: bool,
    scope: Option<(u64, u64)>,
    // Tail refresh: start scanning at (byte, 1-based line) instead of 0,
    // so follow-append re-scans only new bytes. None = full scan.
    seek_to: Option<(u64, u64)>,
    encoding: Encoding,
    bom_len: usize,
) {    std::thread::spawn(move || {
        use std::io::Read;
        let SearchJobParams { path, generation, gen_shared, tx, cancel } = params;
        if query.trim().is_empty() {
            let _ = tx.send(SearchBatchMsg {
                generation,
                batch: Vec::new(),
                done: true,
                truncated: false,
                error: None,
                scanned: 0,
                total: 0,
            grand_total: 0,
            });
            return;
        }
        // Compile regex once (bytes).
        // Fast engine first; complex patterns (look-around, backrefs)
        // route to the sequential fancy worker instead of erroring out.
        // (Rebuilds `params` for the handoff; other arms keep ownership.)
        if regex_on {
            match crate::engine::search::compile_regex_auto(&query, case_sensitive) {
                Ok(crate::engine::search::CompiledRegex::Fancy(_)) => {
                    let params = SearchJobParams { path, generation, gen_shared, tx, cancel };
                    spawn_fancy_search(params, query, case_sensitive, scope, seek_to, encoding, bom_len);
                    return;
                }
                Ok(crate::engine::search::CompiledRegex::Fast(_)) => {}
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
            }
        }
        let re: Option<regex::bytes::Regex> = if regex_on {
            let mut b = regex::bytes::RegexBuilder::new(&query);
            b.case_insensitive(!case_sensitive);
            match b.build() {
                Ok(r) => Some(r),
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
            }
        } else if !case_sensitive {
            // Literal insensitif = regex Unicode-CI atas needle yang
            // di-escape: TANPA salinan lowercase 4 MiB per chunk + fold
            // Unicode penuh (É/É, Cyrillic) — paritas klaim engine.
            // (Dulu: Finder di atas ASCII-fold — salah untuk non-ASCII.)
            let pat = regex::escape(&query);
            let mut b = regex::bytes::RegexBuilder::new(&pat);
            b.case_insensitive(true);
            match b.build() {
                Ok(r) => Some(r),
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
            }
        } else {
            None
        };
        // Finder byte-exact hanya untuk literal sensitif; semua jalur
        // insensitif lewat cabang regex di atas.
        let needle_cmp: Vec<u8> = if !regex_on && case_sensitive {
            query.as_bytes().to_vec()
        } else {
            Vec::new()
        };
        let finder = if !regex_on && case_sensitive {
            Some(memchr::memmem::Finder::new(&needle_cmp))
        } else {
            None
        };

        // C-D2: Prefilter / matcher Aho-Corasick untuk query regex berpola alternasi literal (A|B|C).
        let pure_literal_ac = if regex_on {
            extract_literal_alternations(&query).and_then(|lits| {
                aho_corasick::AhoCorasick::builder()
                    .ascii_case_insensitive(!case_sensitive)
                    .match_kind(aho_corasick::MatchKind::LeftmostFirst)
                    .build(&lits)
                    .ok()
            })
        } else {
            None
        };

        // C-D1: Paralelisasi Rayon untuk Chunk-Level Search via memory map.
        // Jalur UTF-16 (wide) di-decode per-chunk ke UTF-8 dulu, lalu
        // dipindai dengan matcher teks yang sama (nomor baris dipetakan
        // dari newline wide di chunk sumber).
        if let Ok(m) = crate::engine::mmap::open_mmap(&path) {
            let total_size = m.len() as u64;
            if total_size == 0 {
                let _ = tx.send(SearchBatchMsg {
                    generation,
                    batch: Vec::new(),
                    done: true,
                    truncated: false,
                    error: None,
                    scanned: 0,
                    total: 0,
                grand_total: 0,
                });
                return;
            }

            let (start_offset, initial_line) = match seek_to {
                Some((sb, sl)) if sb < total_size => (sb as usize, sl.max(1)),
                Some(_) => {
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: Vec::new(),
                        done: true,
                        truncated: false,
                        error: None,
                        scanned: total_size,
                        total: total_size,
                    grand_total: 0,
                    });
                    return;
                }
                None => (0usize, 1u64),
            };

            let wide = encoding.is_wide();
            let le = encoding == Encoding::Utf16Le;
            let effective_bom = if start_offset == 0 { bom_len } else { 0 };

            // Chunk boundaries snap to line starts only (one memchr to the
            // next newline per boundary). Line numbers are NOT counted up
            // front any more: each worker counts its own chunk's newlines
            // and the ordered emitter prefix-sums them. The first batch no
            // longer waits for a serial full-file pass (cold cache = the
            // whole file read twice before).
            let slice = &m[start_offset..];
            let chunk_target = search::effective_chunk_bytes();
            let mut chunk_ranges: Vec<(usize, usize)> = Vec::new();
            {
                let mut pos = 0usize;
                while pos < slice.len() {
                    let mut next = (pos + chunk_target).min(slice.len());
                    if next < slice.len() {
                        if wide {
                            let p = next + (next & 1);
                            if p + 1 >= slice.len() {
                                next = slice.len();
                            } else {
                                match find_nl_wide(slice, p, le) {
                                    Some(i) => next = i + 2,
                                    None => next = slice.len(),
                                }
                            }
                        } else if let Some(nl) = memchr::memchr(b'\n', &slice[next..]) {
                            next += nl + 1;
                        } else {
                            next = slice.len();
                        }
                    }
                    chunk_ranges.push((pos, next));
                    pos = next;
                }
            }

            let finder_ref = finder.as_ref();
            let re_ref = re.as_ref();
            let ac_ref = pure_literal_ac.as_ref();
            let needle_len = needle_cmp.len();
            let n = chunk_ranges.len();
            let cap = search::effective_max_hits();
            // Global stored-hit budget: workers switch to count-only once the
            // display cap is reached (bounded RAM even with 10k chunks).
            let stored = AtomicU64::new(0);
            let next_chunk = std::sync::atomic::AtomicUsize::new(0);
            let stop = AtomicBool::new(false);
            // (idx, hits with chunk-relative line numbers, exact total, newlines)
            let (ctx_tx, ctx_rx) = std::sync::mpsc::channel::<(usize, Vec<Hit>, u64, u64)>();

            let mut pending: Vec<Hit> = Vec::with_capacity(search::SEARCH_BATCH);
            let mut total_found = 0usize;
            let mut grand_total: u64 = 0;
            let mut truncated = false;
            let mut aborted = false;

            std::thread::scope(|scope_t| {
                let chunk_ranges = &chunk_ranges;
                let stored = &stored;
                let next_chunk = &next_chunk;
                let stop = &stop;
                let gen_shared = &gen_shared;
                let cancel = &cancel;
                scope_t.spawn(move || {
                    // Workers pull chunks in file order (shared cursor) so
                    // completion is near-sequential and the ordered emitter
                    // can stream from the top of the file immediately
                    // (a split range would finish the middle first).
                    let workers = rayon::current_num_threads().max(1);
                    (0..workers).into_par_iter().for_each(|_| loop {
                        if stop.load(Ordering::Relaxed) || job_stale(gen_shared, generation, cancel) {
                            return;
                        }
                        let i = next_chunk.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            return;
                        }
                        let (start, end) = chunk_ranges[i];
                        let used = stored.load(Ordering::Relaxed) as usize;
                        let limit = cap.saturating_sub(used);
                        let chunk = &slice[start..end];
                        let (hits, chunk_total) = if wide {
                            scan_wide_chunk(
                                chunk,
                                (start_offset + start) as u64,
                                1,
                                encoding,
                                effective_bom,
                                i == 0,
                                finder_ref,
                                needle_len,
                                re_ref,
                                ac_ref,
                                case_sensitive,
                                scope,
                                limit,
                            )
                        } else {
                            search_chunk_bytes(
                                chunk,
                                (start_offset + start) as u64,
                                1,
                                finder_ref,
                                needle_len,
                                re_ref,
                                ac_ref,
                                case_sensitive,
                                scope,
                                limit,
                            )
                        };
                        stored.fetch_add(hits.len() as u64, Ordering::Relaxed);
                        let nls = if wide {
                            count_nl_wide(chunk, le)
                        } else {
                            memchr::memchr_iter(b'\n', chunk).count() as u64
                        };
                        if ctx_tx.send((i, hits, chunk_total, nls)).is_err() {
                            stop.store(true, Ordering::Relaxed);
                            return;
                        }
                    });
                    drop(ctx_tx);
                });

                // Ordered emitter (this thread): buffer out-of-order chunks,
                // emit in file order with absolute line numbers.
                let mut parked: std::collections::BTreeMap<usize, (Vec<Hit>, u64, u64)> =
                    std::collections::BTreeMap::new();
                let mut expect = 0usize;
                let mut line_base = initial_line;
                let mut last_send = Instant::now();
                for (idx, hits, chunk_total, nls) in ctx_rx.iter() {
                    if job_stale(gen_shared, generation, cancel) {
                        stop.store(true, Ordering::Relaxed);
                        aborted = true;
                        break;
                    }
                    parked.insert(idx, (hits, chunk_total, nls));
                    while let Some((hits, chunk_total, nls)) = parked.remove(&expect) {
                        grand_total += chunk_total;
                        let (_, end) = chunk_ranges[expect];
                        let scanned_bytes = (start_offset + end) as u64;
                        if !truncated {
                            for mut hit in hits {
                                if total_found >= cap {
                                    truncated = true;
                                    break;
                                }
                                hit.line += line_base - 1;
                                pending.push(hit);
                                total_found += 1;
                                if pending.len() >= search::SEARCH_BATCH {
                                    let _ = tx.send(SearchBatchMsg {
                                        generation,
                                        batch: std::mem::take(&mut pending),
                                        done: false,
                                        truncated: false,
                                        error: None,
                                        scanned: scanned_bytes,
                                        total: total_size,
                                        grand_total,
                                    });
                                    last_send = Instant::now();
                                }
                            }
                            if chunk_total > 0 && total_found >= cap && grand_total > total_found as u64 {
                                truncated = true;
                            }
                        }
                        line_base += nls;
                        expect += 1;
                        // Flush per chunk (progress stays live even with no hits).
                        if !pending.is_empty() || last_send.elapsed() > Duration::from_millis(100) {
                            let _ = tx.send(SearchBatchMsg {
                                generation,
                                batch: std::mem::take(&mut pending),
                                done: false,
                                truncated: false,
                                error: None,
                                scanned: scanned_bytes,
                                total: total_size,
                                grand_total,
                            });
                            last_send = Instant::now();
                        }
                    }
                }
            });

            if aborted || job_stale(&gen_shared, generation, &cancel) {
                return;
            }
            let _ = tx.send(SearchBatchMsg {
                generation,
                batch: std::mem::take(&mut pending),
                done: true,
                truncated,
                error: None,
                scanned: total_size,
                total: total_size,
                grand_total,
            });
            return;
        }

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
        let total_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // P0-4: wide (UTF-16) tanpa mmap â€” jalur per-baris (paritas fancy
        // worker, matcher literal/regex tetap cepat per baris).
        if encoding.is_wide() {
            let le = encoding == Encoding::Utf16Le;
            let mut reader = WideLineReader::new(
                std::io::BufReader::with_capacity(1024 * 1024, file),
                le,
            );
            let mut line_no: u64 = 1;
            let mut byte_off: u64 = 0;
            let mut pending: Vec<Hit> = Vec::with_capacity(search::SEARCH_BATCH);
            let mut total_found: usize = 0;
            let mut grand_total: u64 = 0;
            let mut truncated = false;
            let mut buf: Vec<u8> = Vec::new();
            let mut first = true;
            if let Some((sb, sl)) = seek_to
                && reader.seek_start(sb).is_ok() {
                    byte_off = sb;
                    line_no = sl.max(1);
                    first = sb == 0;
                }
            loop {
                if job_stale(&gen_shared, generation, &cancel) {
                    return;
                }
                buf.clear();
                let n = reader.read_line(&mut buf);
                if n == 0 && buf.is_empty() {
                    break;
                }
                let line_start = byte_off;
                byte_off += if n > 0 { n } else { buf.len() as u64 };
                let mut lb = &buf[..];
                let (n1, n2) = if le { (0x0Au8, 0x00u8) } else { (0x00u8, 0x0Au8) };
                if lb.len() >= 2 && lb[lb.len() - 2] == n1 && lb[lb.len() - 1] == n2 {
                    lb = &lb[..lb.len() - 2];
                    let (c1, c2) = if le { (0x0Du8, 0x00u8) } else { (0x00u8, 0x0Du8) };
                    if lb.len() >= 2 && lb[lb.len() - 2] == c1 && lb[lb.len() - 1] == c2 {
                        lb = &lb[..lb.len() - 2];
                    }
                }
                if first {
                    first = false;
                    if bom_len > 0 && lb.len() >= bom_len {
                        lb = &lb[bom_len..];
                    }
                }
                if body_nonempty(lb) {
                    let text = crate::engine::decode::decode_bytes(lb, encoding);
                    let ts: &str = &text;
                    let mut line_done = false; // one hit per line
                    let mut add_hit = |s: usize,
                                     e: usize,
                                     pending: &mut Vec<Hit>,
                                     total_found: &mut usize,
                                     grand_total: &mut u64| {
                        if e == s || line_done {
                            return;
                        }
                        if let Some((ss, ee)) = scope {
                            let gp = line_start + s as u64;
                            if gp < ss || gp >= ee {
                                return;
                            }
                        }
                        line_done = true;
                        *grand_total += 1;
                        if *total_found >= search::effective_max_hits() {
                            return; // count-only past the cap
                        }
                        pending.push(Hit {
                            line: line_no,
                            byte: line_start,
                            col_start: s as u32,
                            col_end: e as u32,
                        });
                        *total_found += 1;
                    };
                    if let Some(f) = finder.as_ref() {
                        if case_sensitive {
                            for m in f.find_iter(ts.as_bytes()) {
                                add_hit(
                                    m,
                                    m + needle_cmp.len(),
                                    &mut pending,
                                    &mut total_found,
                                    &mut grand_total,
                                );
                            }
                        } else {
                            let hay = ts.to_lowercase();
                            let nl = String::from_utf8_lossy(&needle_cmp).to_lowercase();
                            let mut from = 0usize;
                            while let Some(rel) = find_sub_ci(&hay, &nl, from) {
                                add_hit(
                                    rel,
                                    rel + nl.len(),
                                    &mut pending,
                                    &mut total_found,
                                    &mut grand_total,
                                );
                                from = rel + nl.len().max(1);
                            }
                        }
                    } else if let Some(re) = re.as_ref() {
                        for m in re.find_iter(ts.as_bytes()) {
                            add_hit(
                                m.start(),
                                m.end(),
                                &mut pending,
                                &mut total_found,
                                &mut grand_total,
                            );
                        }
                    } else if let Some(ac) = pure_literal_ac.as_ref() {
                        for m in ac.find_iter(ts.as_bytes()) {
                            add_hit(
                                m.start(),
                                m.end(),
                                &mut pending,
                                &mut total_found,
                                &mut grand_total,
                            );
                        }
                    }
                    if pending.len() >= search::SEARCH_BATCH {
                        let b = std::mem::take(&mut pending);
                        let _ = tx.send(SearchBatchMsg {
                            generation,
                            batch: b,
                            done: false,
                            truncated: false,
                            error: None,
                            scanned: byte_off,
                            total: total_size,
                            grand_total,
                        });
                    }
                    if !truncated && total_found >= search::effective_max_hits() {
                        truncated = true;
                    }
                    // Count-only tail: keep progress alive every 16k lines.
                    if truncated && line_no.is_multiple_of(16384) {
                        let _ = tx.send(SearchBatchMsg {
                            generation,
                            batch: Vec::new(),
                            done: false,
                            truncated: false,
                            error: None,
                            scanned: byte_off,
                            total: total_size,
                            grand_total,
                        });
                    }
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
                scanned: total_size,
                total: total_size,
                grand_total,
            });
            return;
        }
        let mut reader = std::io::BufReader::with_capacity(4 * 1024 * 1024, file);
        let chunk_size = search::effective_chunk_bytes();
        let mut carry: Vec<u8> = Vec::new(); // overlap tail
        let mut global_offset: u64 = 0;
        let mut line_no: u64 = 1;
        if let Some((sb, sl)) = seek_to {
            // Gagal seek = pindai penuh (benar, lebih lambat). Praktis tak terjadi.
            use std::io::Seek;
            if reader.seek(std::io::SeekFrom::Start(sb)).is_ok() {
                global_offset = sb;
                line_no = sl.max(1);
            }
        }
        let mut pending: Vec<Hit> = Vec::with_capacity(search::SEARCH_BATCH);
        let mut total_found: usize = 0;
        let mut grand_total: u64 = 0;
        let mut truncated = false;
        // One hit per line (also across chunk boundaries).
        let mut last_hit_line: u64 = 0;
        // Track whether previous chunk ended mid-line to fix line numbers:
        // line_no always counts lines started. carry holds tail bytes of prev chunk
        // (up to overlap) that may contain a partial line; we handle by scanning
        // combined = carry + chunk for matches but only report matches starting
        // at >= carry_len - overlap_guard? Simplify: report matches in combined
        // whose start >= carry.len() except first chunk, plus handle cross-boundary
        // by overlap = needle.len(). Finder (literal sensitif) butuh
        // overlap sepanjang needle; cabang regex (termasuk
        // literal-insensitif CI) memakai ekor 8 KiB yang sound untuk
        // needle berapa pun (match yang menyentuh byte fresh selalu
        // dilaporkan; yang penuh di carry sudah dilaporkan).
        let overlap = if finder.is_some() {
            needle_cmp.len().min(16 * 1024)
        } else {
            8 * 1024
        };
        loop {
            if job_stale(&gen_shared, generation, &cancel) {
                return; // dibatalkan (search_gen)
            }
            // Build combined buffer: carry + new bytes
            let mut combined = std::mem::take(&mut carry);
            let combined_base = global_offset.saturating_sub(combined.len() as u64);
            // read next chunk after carry
            let mut tmp = vec![0u8; chunk_size];
            let n = match reader.read(&mut tmp) {
                Ok(0) => 0,
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: Vec::new(),
                        done: true,
                        truncated,
                        error: Some(format!("Gagal membaca file: {}", e)),
                        scanned: global_offset,
                        total: total_size,
                        grand_total,
                    });
                    return;
                }
            };
            if n == 0 && combined.is_empty() {
                break;
            }
            tmp.truncate(n);
            // line number at combined start:
            // combined_base corresponds to (global_offset - carry_len). line_no tracks
            // lines up to global_offset. Rewind line_no by newlines in carry? We kept
            // carry as tail of previous combined that was already counted. To avoid
            // double counting, recompute: newlines in carry were already counted when
            // advancing line_no past them? We set carry from tail AFTER counting, so
            // line_no currently points past carry. So start_line = line_no - nl(carry).
            let carry_nl = memchr::memchr_iter(b'\n', &combined).count() as u64;
            let cur_line = line_no.saturating_sub(carry_nl);
            let carry_len = combined.len();
            combined.extend_from_slice(&tmp);
            let is_last = n < chunk_size;
            // Cakupan byte: lewati bongkah di luar interval (tetap hitung
            // baris/carry agar penomoran persis; cocok tepi difilter per-match).
            if let Some((ss, ee)) = scope {
                let cs = combined_base;
                let ce = combined_base + combined.len() as u64;
                if ce <= ss || cs >= ee {
                    line_no += memchr::memchr_iter(b'\n', &tmp).count() as u64;
                    global_offset += n as u64;
                    let tail = overlap.min(combined.len());
                    carry = combined[combined.len() - tail..].to_vec();
                    if is_last {
                        break;
                    }
                    continue;
                }
            }
            // Search in combined. Cabang literal-byte hanya bila Finder
            // ada (literal sensitif); insensitif + regex lewat mesin CI.
            if let Some(f) = finder.as_ref() {
                let hay: &[u8] = &combined;
                // Incremental line mapping: `find_iter` yields matches in
                // ascending order, so line(m) = line(prev) + newlines in
                // hay[prev_m..m]. One memchr pass total per chunk, O(1) per
                // hit â€” no line table, no binary search. Anchored at
                // combined[0], whose line is cur_line.
                let mut prev_m = 0usize;
                let mut prev_line = cur_line;
                let mut prev_ls = 0usize;
                for m in f.find_iter(hay) {
                    if job_stale(&gen_shared, generation, &cancel) {
                        return;
                    }
                    // Matches fully inside the carried prefix were already
                    // reported by the previous chunk (all their bytes were
                    // visible there). Matches reaching into fresh bytes are
                    // new: the previous chunk could not yield them.
                    if m + needle_cmp.len() <= carry_len {
                        continue;
                    }
                    // Advance (line, line-start) from the previous match.
                    // Gaps partition hay[0..m], so the newline total is exact.
                    let gap = &hay[prev_m..m];
                    let mut nl = 0u64;
                    let mut last_nl = 0usize;
                    for i in memchr::memchr_iter(b'\n', gap) {
                        nl += 1;
                        last_nl = i;
                    }
                    let (gline, ls) = if nl == 0 {
                        (prev_line, prev_ls)
                    } else {
                        (prev_line + nl, prev_m + last_nl + 1)
                    };
                    prev_m = m;
                    prev_line = gline;
                    prev_ls = ls;
                    let hit = Hit {
                        line: gline,
                        byte: combined_base + ls as u64,
                        col_start: (m - ls) as u32,
                        col_end: (m - ls + needle_cmp.len()) as u32,
                    };
                    if let Some((ss, ee)) = scope {
                        let gp = combined_base + m as u64;
                        if gp < ss || gp >= ee {
                            continue;
                        }
                    }
                    if gline == last_hit_line {
                        continue;
                    }
                    last_hit_line = gline;
                    grand_total += 1;
                    if total_found < search::effective_max_hits() {
                        pending.push(hit);
                        total_found += 1;
                        if pending.len() >= search::SEARCH_BATCH {
                            let b = std::mem::take(&mut pending);
                            let _ = tx.send(SearchBatchMsg {
                                generation,
                                batch: b,
                                done: false,
                                truncated: false,
                                error: None,
                                scanned: global_offset,
                                total: total_size,
                                grand_total,
                            });
                        }
                    } else if !truncated {
                        truncated = true;
                    }
                }
                // Fresh bytes only (carry was counted in its own chunk).
                let nl_new = memchr::memchr_iter(b'\n', &tmp).count() as u64;
                line_no += nl_new;
                global_offset += n as u64;
                // new carry = tail overlap of combined
                let tail = overlap.min(combined.len());
                carry = combined[combined.len() - tail..].to_vec();
                if !pending.is_empty() && (pending.len() >= 200 || is_last) {
                    let b = std::mem::take(&mut pending);
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: b,
                        done: false,
                        truncated: false,
                        error: None,
                        scanned: global_offset,
                        total: total_size,
                        grand_total,
                    });
                }
                // Count-only tail: no stored hits left, but keep exact
                // progress (one message per chunk is cheap).
                if truncated {
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: Vec::new(),
                        done: false,
                        truncated: false,
                        error: None,
                        scanned: global_offset,
                        total: total_size,
                        grand_total,
                    });
                }
                if is_last {
                    break;
                }
            } else {
                // Regex path: search combined as bytes.
                let re = re.as_ref().unwrap();
                // Same incremental line mapping as the literal path: no
                // line table, no binary search, O(1) amortised per hit.
                let mut prev_s = 0usize;
                let mut prev_line = cur_line;
                let mut prev_ls = 0usize;
                for m in re.find_iter(&combined) {
                    if job_stale(&gen_shared, generation, &cancel) {
                        return;
                    }
                    let (s, e) = (m.start(), m.end());
                    if e == s {
                        continue;
                    }
                    // Same dedup as the literal path: fully inside the carried
                    // prefix means the previous chunk already reported it.
                    if e <= carry_len {
                        continue;
                    }
                    if let Some((ss, ee)) = scope {
                        let gp = combined_base + s as u64;
                        if gp < ss || gp >= ee {
                            continue;
                        }
                    }
                    // Advance (line, line-start) from the previous match.
                    let gap = &combined[prev_s..s];
                    let mut nl = 0u64;
                    let mut last_nl = 0usize;
                    for i in memchr::memchr_iter(b'\n', gap) {
                        nl += 1;
                        last_nl = i;
                    }
                    let (gline, ls) = if nl == 0 {
                        (prev_line, prev_ls)
                    } else {
                        (prev_line + nl, prev_s + last_nl + 1)
                    };
                    prev_s = s;
                    prev_line = gline;
                    prev_ls = ls;
                    if gline == last_hit_line {
                        continue;
                    }
                    last_hit_line = gline;
                    let line_end = memchr::memchr(b'\n', &combined[s..]).map(|k| s + k).unwrap_or(combined.len());
                    let ce = e.min(line_end).saturating_sub(ls) as u32;
                    grand_total += 1;
                    if total_found < search::effective_max_hits() {
                        pending.push(Hit {
                            line: gline,
                            byte: combined_base + ls as u64,
                            col_start: s.saturating_sub(ls) as u32,
                            col_end: ce,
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
                                scanned: global_offset,
                                total: total_size,
                                grand_total,
                            });
                        }
                    } else if !truncated {
                        truncated = true;
                    }
                }
                let nl_new = memchr::memchr_iter(b'\n', &tmp).count() as u64;
                line_no += nl_new;
                global_offset += n as u64;
                let tail = overlap.min(combined.len());
                carry = combined[combined.len() - tail..].to_vec();
                if !pending.is_empty() && (pending.len() >= 200 || is_last) {
                    let b = std::mem::take(&mut pending);
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: b,
                        done: false,
                        truncated: false,
                        error: None,
                        scanned: global_offset,
                        total: total_size,
                        grand_total,
                    });
                }
                // Count-only tail: keep exact progress (one message/chunk).
                if truncated {
                    let _ = tx.send(SearchBatchMsg {
                        generation,
                        batch: Vec::new(),
                        done: false,
                        truncated: false,
                        error: None,
                        scanned: global_offset,
                        total: total_size,
                        grand_total,
                    });
                }
                if is_last {
                    break;
                }
            }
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
            scanned: total_size,
            total: total_size,
            grand_total,
        });
    });
}
