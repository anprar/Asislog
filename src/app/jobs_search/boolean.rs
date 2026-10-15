// English comments: boolean-query search worker.

use super::*;

/// Worker pencarian boolean: evaluasi AST per baris terdecode.
/// UTF-16 didukung: splitter baris wide menyatukan unit 2-byte
/// (0A 00 / 00 0A) sehingga decode per baris tetap benar.
pub(crate) fn spawn_bool_search(
    params: SearchJobParams,
    ast: crate::engine::query::Query,
    encoding: Encoding,
    bom_len: usize,
    case_sensitive: bool,
    scope_lines: Option<(u64, u64)>,
    // Tail refresh: start at (byte, 1-based line). None = full scan.
    seek_to: Option<(u64, u64)>,
) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let SearchJobParams { path, gen, gen_shared, tx, cancel } = params;
        let wide = encoding.is_wide();
        let le = encoding == Encoding::Utf16Le;
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                let _ = tx.send(SearchBatchMsg {
                    gen,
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
        // Wide: pembelah baris ber-carry (tanpa byte hilang antar-baris).
        // Narrow: BufReader biasa dengan read_until(b'\n').
        let mut narrow_reader: Option<std::io::BufReader<std::fs::File>> = None;
        let mut wide_reader: Option<WideLineReader<std::fs::File>> = if wide {
            Some(WideLineReader::new(
                std::io::BufReader::with_capacity(1024 * 1024, file),
                le,
            ))
        } else {
            narrow_reader = Some(std::io::BufReader::with_capacity(1024 * 1024, file));
            None
        };
        let terms: Vec<String> = ast
            .positive_terms()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let term_refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
        // Byte prefilter plan (engine/query.rs): union automaton, required
        // Finder, or both â€” chosen so every skipped line provably cannot
        // match. Insensitive queries fold each line for the Finder, so the
        // union (native ASCII case-fold, zero-alloc) rejects first there.
        let plan = ast.prefilter_plan(case_sensitive);
        // ASCII-fold prefilters are EXACT only for ASCII terms: an
        // insensitive "éclair" must NOT be rejected by an ASCII-folded
        // automaton (false negative!). Non-ASCII terms skip the byte
        // prefilter and take the exact Unicode path per line.
        let terms_ascii = terms.iter().all(|t| t.is_ascii());
        let use_union = matches!(
            plan,
            crate::engine::query::PrefilterPlan::UnionThenRequired
                | crate::engine::query::PrefilterPlan::UnionOnly
        ) && (case_sensitive || terms_ascii);
        let use_required = matches!(
            plan,
            crate::engine::query::PrefilterPlan::UnionThenRequired
                | crate::engine::query::PrefilterPlan::RequiredOnly
        );
        // Prefilter berjalan pada teks terdecode (UTF-16 included); pattern
        // byte di-lowercase ASCII untuk Finder tetap valid pada teks UTF-8
        // selama term-nya ASCII (dijamin filter di atas).
        let prefilter: Option<aho_corasick::AhoCorasick> = if use_union && !terms.is_empty() {
            let mut builder = aho_corasick::AhoCorasickBuilder::new();
            if !case_sensitive {
                builder.ascii_case_insensitive(true);
            }
            builder.build(&terms).ok()
        } else {
            None
        };
        // Conjunction-aware fast path: every full match must contain each
        // required term, so ONE Finder on the longest (= most selective)
        // beats the union automaton and subsumes it (its passers are a
        // subset of union passers). Sound for any shape, no safety gate.
        // Insensitif: pilih required term ASCII terpanjang (fold ASCII
        // eksak di sana); bila tak ada, prefilter mati — jalur eksak Unicode.
        let required_pat: Option<Vec<u8>> = if use_required {
            ast.required_terms()
                .into_iter()
                .filter(|t| !t.is_empty() && (case_sensitive || t.is_ascii()))
                .max_by_key(|t| t.len())
                .map(|t| {
                    if case_sensitive {
                        t.as_bytes().to_vec()
                    } else {
                        t.as_bytes().to_ascii_lowercase()
                    }
                })
                .filter(|p| !p.is_empty())
        } else {
            None
        };
        let required_finder: Option<memchr::memmem::Finder> =
            required_pat.as_deref().map(memchr::memmem::Finder::new);
        // Scratch fold buffer (reused per line, no realloc churn).
        let mut fold_buf: Vec<u8> = Vec::new();
        let mut line_no: u64 = 1;
        let mut byte_off: u64 = 0;
        let mut scanned: u64 = 0;
        let mut pending: Vec<Hit> = Vec::with_capacity(search::SEARCH_BATCH);
        let mut total_found: usize = 0;
        let mut grand_total: u64 = 0;
        let mut truncated = false;
        let mut buf: Vec<u8> = Vec::new();
        // Lewati BOM pada baris pertama (kecuali seek melewatinya).
        let mut first = true;
        if let Some((sb, sl)) = seek_to {
            use std::io::Seek;
            let seek_ok = if let Some(wr) = wide_reader.as_mut() {
                wr.seek_start(sb).is_ok()
            } else if let Some(nr) = narrow_reader.as_mut() {
                nr.seek(std::io::SeekFrom::Start(sb)).is_ok()
            } else {
                false
            };
            if seek_ok {
                byte_off = sb;
                scanned = sb;
                line_no = sl.max(1);
                first = sb == 0;
            }
        }
        loop {
            if job_stale(&gen_shared, gen, &cancel) {
                return;
            }
            buf.clear();
            let n: u64 = if let Some(wr) = wide_reader.as_mut() {
                wr.read_line(&mut buf)
            } else if let Some(nr) = narrow_reader.as_mut() {
                match nr.read_until(b'\n', &mut buf) {
                    Ok(0) => 0,
                    Ok(n) => n as u64,
                    Err(_) => 0,
                }
            } else {
                0
            };
            if n == 0 && buf.is_empty() {
                break;
            }
            if n == 0 {
                // EOF on a trailing partial line: process what's in buf.
                scanned += buf.len() as u64;
            }
            let line_start = byte_off;
            byte_off += if n > 0 { n } else { buf.len() as u64 };
            if n > 0 {
                scanned += n;
            }
            let mut lb = &buf[..];
            if wide {
                // strip wide newline (2 byte) + wide CR bila ada.
                if lb.len() >= 2 {
                    let (n1, n2) = if le { (0x0A, 0x00) } else { (0x00, 0x0A) };
                    if lb[lb.len() - 2] == n1 && lb[lb.len() - 1] == n2 {
                        lb = &lb[..lb.len() - 2];
                        // CR sebelum LF: 0D 00 / 00 0D.
                        let (c1, c2) = if le { (0x0D, 0x00) } else { (0x00, 0x0D) };
                        if lb.len() >= 2 && lb[lb.len() - 2] == c1 && lb[lb.len() - 1] == c2 {
                            lb = &lb[..lb.len() - 2];
                        }
                    }
                }
            } else if lb.ends_with(b"\n") {
                lb = &lb[..lb.len() - 1];
            }
            if first {
                first = false;
                if bom_len > 0 && lb.len() >= bom_len {
                    lb = &lb[bom_len..];
                }
            }
            let mut bytes = lb;
            if !bytes.is_empty() && bytes[bytes.len() - 1] == b'\r' && !wide {
                bytes = &bytes[..bytes.len() - 1];
            }
            // Cakupan baris: lewati decode/match di luar interval.
            if let Some((lo, hi)) = scope_lines {
                if line_no < lo || line_no > hi {
                    line_no += 1;
                    continue;
                }
            }
            // Prefilter hierarchy per plan: union rejects first when present
            // (cheap, zero-alloc), required Finder second; exact path last.
            // UnionThenRequired keeps both sound: union only runs under the
            // safety gate, required is sound for any shape. All prefilters
            // operate on the DECODED text so UTF-16 lines take the same
            // fast path as byte-oriented ones.
            let text;
            let text_ref: &str = if use_union || use_required {
                text = crate::engine::decode::decode_bytes(bytes, encoding);
                if use_union {
                    if let Some(ac) = prefilter.as_ref() {
                        // Byte prefilter: lines without any positive term cannot match.
                        if !ac.is_match(text.as_bytes()) {
                            line_no += 1;
                            continue;
                        }
                    }
                }
                if use_required {
                    if let Some(f) = required_finder.as_ref() {
                        let hit = if case_sensitive {
                            f.find(text.as_bytes()).is_some()
                        } else {
                            fold_buf.clear();
                            fold_buf.extend_from_slice(text.as_bytes());
                            fold_buf.make_ascii_lowercase();
                            f.find(&fold_buf).is_some()
                        };
                        if !hit {
                            line_no += 1;
                            continue;
                        }
                    }
                }
                &text
            } else {
                text = crate::engine::decode::decode_bytes(bytes, encoding);
                &text
            };
            if ast.matches(text_ref, case_sensitive) {
                let (cs, ce) =
                    crate::engine::query::first_match_span(text_ref, &term_refs, case_sensitive);
                grand_total += 1;
                if total_found < search::effective_max_hits() {
                    pending.push(Hit {
                        line: line_no,
                        byte: line_start + if bom_len > 0 && line_no == 1 { bom_len as u64 } else { 0 },
                        col_start: cs,
                        col_end: ce,
                    });
                    total_found += 1;
                    if pending.len() >= search::SEARCH_BATCH {
                        let b = std::mem::take(&mut pending);
                        let _ = tx.send(SearchBatchMsg {
                            gen,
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
                    gen,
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
        if job_stale(&gen_shared, gen, &cancel) {
            return;
        }
        let _ = tx.send(SearchBatchMsg {
            gen,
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
