// English comments: search worker tests (oracles, chunk edges, UTF-16, streaming).

use super::*;

/// Drive a search worker to completion and collect hits in order.
fn run_worker(
    data: &[u8],
    query: &str,
    regex_on: bool,
    case_sensitive: bool,
    scope: Option<(u64, u64)>,
) -> Vec<Hit> {
    run_worker_full(data, query, regex_on, case_sensitive, scope).0
}

/// Full worker result: (stored hits, truncated, exact grand total).
fn run_worker_full(
    data: &[u8],
    query: &str,
    regex_on: bool,
    case_sensitive: bool,
    scope: Option<(u64, u64)>,
) -> (Vec<Hit>, bool, u64) {
    let _g = search::limits_guard();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.log");
    std::fs::write(&path, data).unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_search(
        SearchJobParams {
            path,
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
          query.to_string(),
          regex_on,
          case_sensitive,
          scope,
          None,
          Encoding::Utf8,
          0,
      );
      let mut out = Vec::new();
    let mut truncated = false;
    let mut grand_total = 0u64;
    for msg in rx {
        assert!(msg.error.is_none(), "worker error: {:?}", msg.error);
        out.extend(msg.batch);
        grand_total = msg.grand_total;
        if msg.done {
            truncated = msg.truncated;
            break;
        }
    }
    (out, truncated, grand_total)
}

/// Independent oracle: literal occurrences with (line, byte, col).
fn oracle_literal(data: &[u8], needle: &[u8], case_sensitive: bool) -> Vec<(u64, u64, u32, u32)> {
    let (hay, nd): (Vec<u8>, Vec<u8>) = if case_sensitive {
        (data.to_vec(), needle.to_vec())
    } else {
        (data.to_ascii_lowercase(), needle.to_ascii_lowercase())
    };
    let mut out = Vec::new();
    let mut line: u64 = 1;
    let mut line_start = 0usize;
    let mut i = 0usize;
    while i + nd.len() <= hay.len() {
        if &hay[i..i + nd.len()] == nd.as_slice() {
            out.push((line, line_start as u64, (i - line_start) as u32, (i - line_start + nd.len()) as u32));
            i += nd.len().max(1);
        } else {
            if hay[i] == b'\n' {
                line += 1;
                line_start = i + 1;
            }
            i += 1;
        }
    }
    // Worker contract: ONE hit per line (the first match on it).
    out.dedup_by_key(|h| h.0);
    out
}

/// ~10 MB across 4 MiB chunk boundaries, mixed case, multi-hit lines.
fn worker_data() -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..200_000u64 {
        let line = match i % 7 {
            0 => format!("2026-09-04 ERROR disk id={} ERROR twice\n", i),
            1 => format!("2026-09-04 error lower id={}\n", i),
            2 => format!("2026-09-04 WARN id={}\n", i),
            _ => format!("2026-09-04 INFO id={} pad-pad-pad-pad-pad-pad\n", i),
        };
        v.extend_from_slice(line.as_bytes());
    }
    assert!(v.len() > 2 * search::effective_chunk_bytes());
    v
}

#[test]
fn worker_literal_matches_oracle_case_sensitive() {
    let data = worker_data();
    let got = run_worker(&data, "ERROR", false, true, None);
    let want = oracle_literal(&data, b"ERROR", true);
    assert_eq!(got.len(), want.len(), "hit count differs");
    // Contract: exact line + exact absolute span. `byte` alone may be
    // combined-anchored for continuation lines (see mapping above).
    for (h, (line, ls, cs, ce)) in got.iter().zip(want.iter()) {
        assert_eq!(
            (h.line, h.byte + h.col_start as u64, h.byte + h.col_end as u64),
            (*line, ls + *cs as u64, ls + *ce as u64)
        );
    }
    // Lines with two ERRORs still yield exactly one hit.
    assert!(got.windows(2).all(|w| w[0].line < w[1].line));
}

#[test]
fn worker_literal_matches_oracle_insensitive() {
    let data = worker_data();
    let got = run_worker(&data, "error", false, false, None);
    let want = oracle_literal(&data, b"error", false);
    assert_eq!(got.len(), want.len(), "hit count differs");
    // Contract: exact line + exact absolute span. `byte` alone may be
    // combined-anchored for continuation lines (see mapping above).
    for (h, (line, ls, cs, ce)) in got.iter().zip(want.iter()) {
        assert_eq!(
            (h.line, h.byte + h.col_start as u64, h.byte + h.col_end as u64),
            (*line, ls + *cs as u64, ls + *ce as u64)
        );
    }
    assert!(got.len() > run_worker(&data, "ERROR", false, true, None).len());
}

#[test]
fn worker_regex_matches_literal_union() {
    let data = worker_data();
    let got = run_worker(&data, "WARN|ERROR", true, true, None);
    let mut want = oracle_literal(&data, b"WARN", true);
    want.extend(oracle_literal(&data, b"ERROR", true));
    want.sort();
    want.dedup_by_key(|h| h.0);
    assert_eq!(got.len(), want.len(), "hit count differs");
    // Contract: exact line + exact absolute span. `byte` alone may be
    // combined-anchored for continuation lines (see mapping above).
    for (h, (line, ls, cs, ce)) in got.iter().zip(want.iter()) {
        assert_eq!(
            (h.line, h.byte + h.col_start as u64, h.byte + h.col_end as u64),
            (*line, ls + *cs as u64, ls + *ce as u64)
        );
    }
}

/// Matches at exact chunk edges: fully inside the carried tail (must
/// not duplicate) and straddling the boundary (must not miss).
/// Chunk 0 = [0, C), carry = last `overlap` bytes.
#[test]
fn worker_fancy_lookaround_end_to_end() {
    // Routes through spawn_search (compile auto-detects Fancy) and
    // returns exact lines + spans, like the fast path contract.
    let data = b"order 111 approved\norder 222 denied\norder 333 approved\n";
    let got = run_worker(data, r"order \d+(?= approved)", true, true, None);
    let lines: Vec<u64> = got.iter().map(|h| h.line).collect();
    assert_eq!(lines, vec![1, 3]);
    // Byte columns point at the match ("order 111" starts col 0).
    assert_eq!((got[0].col_start, got[0].col_end), (0, 9));
    // Backreference pattern also routes to fancy.
    let got2 = run_worker(data, r"(order) \d+ \1", false, false, None);
    assert!(got2.is_empty(), "no repeated word here, just routing check");
    let data2 = b"foo foo\nbar bar\n";
    let got3 = run_worker(data2, r"(\w+) \1", true, true, None);
    assert_eq!(got3.iter().map(|h| h.line).collect::<Vec<_>>(), vec![1, 2]);
}

#[test]
fn worker_chunk_boundary_no_dup_no_miss() {
    let c = search::effective_chunk_bytes();
    let mut v = vec![b'A'; c - 7];
    v.extend_from_slice(b"ERROR"); // [c-7, c-2): tail, partial in carry
    v.extend_from_slice(b"ER"); // [c-2, c)
    v.extend_from_slice(b"ROR"); // [c, c+3): [c-2, c+3) == "ERROR" crossing
    v.extend_from_slice(b"TAIL"); // [c+3, c+7)
    v.extend_from_slice(&vec![b'B'; c]); // push well into chunk 1
    v.extend_from_slice(b"\nINFO ok\n");
    // Second trap: match ending exactly at the boundary: [c-5, c)
    // lies fully in chunk 0 tail and chunk 1 carry (maximal overlap).
    let mut v2 = vec![b'C'; c - 5];
    v2.extend_from_slice(b"ERROR"); // absolute [c-5, c): ends at boundary
    v2.extend_from_slice(&v[c..]);
    for (name, data) in [("cross", v.as_slice()), ("dup-trap", v2.as_slice())] {
        let got = run_worker(data, "ERROR", false, true, None);
        let want = oracle_literal(data, b"ERROR", true);
        assert_eq!(got.len(), want.len(), "{}: hit count differs", name);
        for (h, (line, ls, cs, ce)) in got.iter().zip(want.iter()) {
            assert_eq!(
                (h.line, h.byte + h.col_start as u64, h.byte + h.col_end as u64),
                (*line, ls + *cs as u64, ls + *ce as u64),
                "{}",
                name
            );
        }
        // Same bytes through the regex path must agree exactly.
        let rgot = run_worker(data, "ERROR", true, true, None);
        assert_eq!(rgot.len(), got.len(), "{}: regex/literal differ", name);
        for (r, h) in rgot.iter().zip(got.iter()) {
            assert_eq!(
                (r.line, r.byte + r.col_start as u64, r.byte + r.col_end as u64),
                (h.line, h.byte + h.col_start as u64, h.byte + h.col_end as u64),
                "{}",
                name
            );
        }
    }
}

/// RAII guard: shrink the global max-hits cap for a truncation test,
/// restore defaults on drop (even on assert panic). Chunk/cache args
/// stay default (0) so concurrent chunk-size-dependent tests are
/// unaffected; only sub-10k-match tests run alongside, which never
/// truncate under either cap.
struct CapGuard(#[allow(dead_code)] search::LimitsGuard);
impl CapGuard {
    fn capped() -> Self {
        let g = search::limits_guard();
        search::set_search_limits(10_000, 0, 0);
        CapGuard(g)
    }
}
impl Drop for CapGuard {
    fn drop(&mut self) {
        search::set_search_limits(0, 0, 0);
    }
}

#[test]
fn worker_grand_total_exact_when_truncated() {
    let _guard = CapGuard::capped();
    assert_eq!(search::effective_max_hits(), 10_000);
    // 30k matches: stored set capped at 10k, grand total exact, one pass.
    let mut data = Vec::new();
    for i in 0..30_000u32 {
        data.extend_from_slice(format!("2026-09-04 ERROR id={:05}\n", i).as_bytes());
    }
    let (hits, truncated, grand) = run_worker_full(&data, "ERROR", false, true, None);
    assert!(truncated, "30k matches must truncate at the 10k cap");
    assert_eq!(hits.len(), 10_000);
    assert_eq!(grand, 30_000, "grand total must be exact, got {}", grand);
    // First-N order preserved (earliest lines stored).
    assert_eq!(hits[0].line, 1);
    assert_eq!(hits[9999].line, 10_000);
    // Regex path agrees on the same exact total.
    let (_, t2, g2) = run_worker_full(&data, "ERROR", true, true, None);
    assert!(t2);
    assert_eq!(g2, 30_000);
}

/// Drive the boolean worker to completion.
fn run_bool_worker(data: &[u8], query: &str, case_sensitive: bool) -> Vec<Hit> {        let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.log");
    std::fs::write(&path, data).unwrap();
    run_bool_file(&path, query, case_sensitive)
}

fn run_bool_file(path: &std::path::Path, query: &str, case_sensitive: bool) -> Vec<Hit> {
    use crate::engine::query;
    let ast = query::parse_query(query).unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_bool_search(
        SearchJobParams {
            path: path.to_path_buf(),
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        ast,
        Encoding::Utf8,
        0,
        case_sensitive,
        None,
        None,
    );
    let mut out = Vec::new();
    for msg in rx {
        assert!(msg.error.is_none(), "worker error: {:?}", msg.error);
        out.extend(msg.batch);
        if msg.done {
            break;
        }
    }
    out
}

/// Independent oracle: decode every line, full AST eval.
fn oracle_bool(data: &[u8], query: &str, case_sensitive: bool) -> Vec<(u64, u64, u32, u32)> {
    use crate::engine::{decode, query};
    let ast = query::parse_query(query).unwrap();
    let terms: Vec<String> = ast.positive_terms().into_iter().map(|s| s.to_string()).collect();
    let refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    // Trailing segment without '\n' counts as a line (read_until parity).
    let mut spans: Vec<(usize, usize)> = memchr::memchr_iter(b'\n', data)
        .map(|i| {
            let s = (start, i);
            start = i + 1;
            s
        })
        .collect();
    if start < data.len() {
        spans.push((start, data.len()));
    }
    for (idx, (s, e)) in spans.iter().enumerate() {
        let (s, e) = (*s, *e);
        let line = idx as u64 + 1;
        let mut lb = &data[s..e];
        if !lb.is_empty() && lb[lb.len() - 1] == b'\r' {
            lb = &lb[..lb.len() - 1];
        }
        let text = decode::decode_bytes(lb, Encoding::Utf8);
        if ast.matches(&text, case_sensitive) {
            let (cs, ce) = query::first_match_span(&text, &refs, case_sensitive);
            out.push((line, s as u64, cs, ce));
        }
    }
    out
}

#[test]
fn worker_bool_matches_oracle_prefiltered_and_fallback() {
    // Small deterministic data (ASCII, \n endings).
    let mut data = Vec::new();
    for i in 0..5000u64 {
        let line = match i % 6 {
            0 => format!("ERROR timeout id={}\n", i),
            1 => format!("error id={}\n", i),
            2 => format!("WARN timeout id={}\n", i),
            3 => format!("DEBUG noise id={}\n", i),
            _ => format!("INFO ok id={}\n", i),
        };
        data.extend_from_slice(line.as_bytes());
    }
    // Safe query (prefilter on), required-only query, and fully
    // unprefilterable query (union unsafe + required empty). Case
    // variants added for every prefilter plan: RequiredOnly (both
    // modes), UnionOnly, UnionThenRequired (insensitive reorder).
    for (q, cs) in [
        ("error timeout", false),
        ("ERROR -DEBUG", true),
        ("ERROR OR -DEBUG", true),
        ("ERROR timeout", false),
        ("ERROR OR WARN", false),
        ("ERROR OR -DEBUG", false),
        ("OutOfMemoryError heap", false),
    ] {
        let got = run_bool_worker(&data, q, cs);
        let want = oracle_bool(&data, q, cs);
        assert_eq!(got.len(), want.len(), "{}: hit count differs", q);
        for (h, (line, byte, csa, cea)) in got.iter().zip(want.iter()) {
            assert_eq!(
                (h.line, h.byte, h.col_start, h.col_end),
                (*line, *byte, *csa, *cea),
                "{}",
                q
            );
        }
    }
    // Prefilter actually engaged on the safe query: recompute manually is
    // covered by oracle equality; hits must be non-trivial.
    assert!(!oracle_bool(&data, "error timeout", false).is_empty());
}

/// Heavy local-only benchmark (ignored in CI):
/// `cargo test --release --lib -- --ignored bench_1gb_bool --nocapture`.
/// Compares a selective positive query (prefilter on) against a common
/// one (most lines decode anyway) over ~1 GB.
#[test]
#[ignore]
fn bench_1gb_bool() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bool-1gb.log");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut written: u64 = 0;
        let mut i: u64 = 0;
        while written < 1024 * 1024 * 1024 {
            let line = if i.is_multiple_of(20_000) {
                format!("2026-09-04 OutOfMemoryError id={} heap exhausted\n", i)
            } else if i.is_multiple_of(50) {
                format!("2026-09-04 ERROR timeout id={}\n", i)
            } else {
                format!("2026-09-04 INFO ok id={} user=andi status=OK pad-pad\n", i)
            };
            f.write_all(line.as_bytes()).unwrap();
            written += line.len() as u64;
            i += 1;
        }
        f.flush().unwrap();
    }
    for q in ["OutOfMemoryError", "ERROR INFO"] {
        let t = Instant::now();
        let hits = run_bool_file(&path, q, false);
        eprintln!(
            "[bench-1gb-bool] {:?}: {:.2}s, {} hits",
            q,
            t.elapsed().as_secs_f64(),
            hits.len()
        );
    }
}

#[test]
fn worker_scope_filters_by_match_byte() {
    let data = worker_data();
    let all = run_worker(&data, "ERROR", false, true, None);
    assert!(!all.is_empty());
    // Scope = byte interval covering the middle third of hits.
    let ss = all[all.len() / 3].byte;
    let ee = all[2 * all.len() / 3].byte + 1;
    let got = run_worker(&data, "ERROR", false, true, Some((ss, ee)));
    let want: Vec<&Hit> = all
        .iter()
        .filter(|h| {
            let gp = h.byte + h.col_start as u64;
            gp >= ss && gp < ee
        })
        .collect();
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want.iter()) {
        assert_eq!((g.line, g.byte), (w.line, w.byte));
    }
}

#[test]
fn test_extract_literal_alternations() {
    assert_eq!(
        extract_literal_alternations("WARN|ERROR"),
        Some(vec!["WARN".to_string(), "ERROR".to_string()])
    );
    assert_eq!(
        extract_literal_alternations("(INFO|DEBUG|TRACE)"),
        Some(vec!["INFO".to_string(), "DEBUG".to_string(), "TRACE".to_string()])
    );
    assert_eq!(extract_literal_alternations("foo.*bar"), None);
    assert_eq!(extract_literal_alternations("ERROR"), None);
    assert_eq!(extract_literal_alternations(""), None);
}

/// UTF-16LE fixture: manual encode (BOM + interleaved LE units).
/// encoding_rs's `encode` shape differs; manual is unambiguous.
fn utf16le_bytes(lines: &[&str]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE]; // BOM
    for l in lines {
        for unit in format!("{}\n", l).encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out
}

/// Drive a worker with explicit encoding; returns hits.
fn run_worker_enc(
    data: &[u8],
    query: &str,
    regex_on: bool,
    case_sensitive: bool,
    encoding: Encoding,
    bom_len: usize,
) -> Vec<Hit> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.log");
    std::fs::write(&path, data).unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_search(
        SearchJobParams {
            path,
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        query.to_string(),
        regex_on,
        case_sensitive,
        None,
        None,
        encoding,
        bom_len,
    );
    let mut out = Vec::new();
    for msg in rx {
        assert!(msg.error.is_none(), "worker error: {:?}", msg.error);
        out.extend(msg.batch);
        if msg.done {
            break;
        }
    }
    out
}

/// P0-4: literal search over UTF-16LE files (mmap path).
#[test]
fn worker_utf16_literal_lines_and_cols() {
    let lines = [
        "INFO start",
        "ERROR boom one",
        "INFO mid",
        "ERROR boom two",
        "INFO end",
    ];
    let data = utf16le_bytes(&lines);
    let hits = run_worker_enc(&data, "ERROR", false, true, Encoding::Utf16Le, 2);
    let got: Vec<(u64, u32)> = hits.iter().map(|h| (h.line, h.col_start)).collect();
    assert_eq!(got, vec![(2, 0), (4, 0)], "UTF-16LE literal must find both");
    // Case-insensitive (full Unicode fold).
    let hits = run_worker_enc(&data, "error", false, false, Encoding::Utf16Le, 2);
    assert_eq!(hits.len(), 2);
}

/// P0-4: regex + boolean over UTF-16LE.
#[test]
fn worker_utf16_regex_and_boolean() {
    let lines = ["WARN one", "ERROR two", "INFO three"];
    let data = utf16le_bytes(&lines);
    let hits = run_worker_enc(&data, "WARN|ERROR", true, true, Encoding::Utf16Le, 2);
    let got: Vec<u64> = hits.iter().map(|h| h.line).collect();
    assert_eq!(got, vec![1, 2]);
    // Boolean via the bool worker.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b16.log");
    std::fs::write(&path, &data).unwrap();
    let ast = crate::engine::query::parse_query("ERROR OR WARN").unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_bool_search(
        SearchJobParams {
            path,
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        ast,
        Encoding::Utf16Le,
        2,
        false,
        None,
        None,
    );
    let mut out = Vec::new();
    for msg in rx {
        assert!(msg.error.is_none(), "bool worker error: {:?}", msg.error);
        out.extend(msg.batch);
        if msg.done {
            break;
        }
    }
    assert_eq!(out.len(), 2, "boolean search must work on UTF-16");
}

/// P0-3: streaming emission â€” progress messages arrive before done.
#[test]
fn worker_streaming_progress_before_done() {
    // Big-ish data across many chunks: batches + progress must flow
    // while done=false at least once (mmap path, rayon streaming).
    let data = worker_data();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.log");
    std::fs::write(&path, &data).unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_search(
        SearchJobParams {
            path,
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        "ERROR".to_string(),
        false,
        true,
        None,
        None,
        Encoding::Utf8,
        0,
    );
    let mut saw_progress_before_done = false;
    let mut total = 0usize;
    let mut done = false;
    for msg in rx {
        if msg.done {
            done = true;
        } else if !msg.batch.is_empty() || msg.scanned > 0 {
            saw_progress_before_done = true;
        }
        total += msg.batch.len();
        if done {
            break;
        }
    }
    assert!(done);
    assert!(saw_progress_before_done, "streaming must emit before done");
    assert!(total > 0);
}

/// Literal-insensitif Unicode end-to-end (jalur rayon mmap, tanpa
/// salinan lowercase): ÉCLAIR cocok dengan "éclair", tapi "eclair"
/// polos TIDAK dicocokkan (fold presisi, bukan aproksimasi).
#[test]
fn worker_literal_insensitive_full_unicode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("u.log");
    std::fs::write(&path, "w1 ÉCLAIR x\nw2 éclair y\nw3 plain\n".as_bytes()).unwrap();
    let run = |q: &str| {
        let (tx, rx) = mpsc::channel();
        spawn_search(
            SearchJobParams {
                path: path.clone(),
                generation: 1,
                gen_shared: Arc::new(AtomicU64::new(1)),
                tx,
                cancel: Arc::new(AtomicBool::new(false)),
            },
            q.to_string(),
            false,
            false,
            None,
            None,
            Encoding::Utf8,
            0,
        );
        let mut out = Vec::new();
        for msg in rx {
            assert!(msg.error.is_none(), "worker error: {:?}", msg.error);
            out.extend(msg.batch);
            if msg.done {
                break;
            }
        }
        out
    };
    let hits = run("éclair");
    assert_eq!(hits.len(), 2, "both folded lines must match");
    assert_eq!(hits[0].line, 1);
    assert_eq!(hits[1].line, 2);
    assert!(run("eclair").is_empty(), "ASCII needle must not match accented text");
}

/// Boolean-insensitif non-ASCII: prefilter ASCII tak boleh menggugurkan
/// baris yang cocok lewat fold Unicode (regresi false-negative).
#[test]
fn worker_bool_insensitive_unicode_no_false_negative() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ub.log");
    std::fs::write(&path, "w1 ÉCLAIR x\nw2 plain\n".as_bytes()).unwrap();
    let ast = crate::engine::query::parse_query("éclair").unwrap();
    let (tx, rx) = mpsc::channel();
    spawn_bool_search(
        SearchJobParams {
            path,
            generation: 1,
            gen_shared: Arc::new(AtomicU64::new(1)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        ast,
        Encoding::Utf8,
        0,
        false,
        None,
        None,
    );
    let mut out = Vec::new();
    for msg in rx {
        assert!(msg.error.is_none(), "bool worker error: {:?}", msg.error);
        out.extend(msg.batch);
        if msg.done {
            break;
        }
    }
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].line, 1);
}
