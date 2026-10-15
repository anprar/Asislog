// English comments: Top-N aggregation for log anomalies (errors & sessions).
// Single pass with strictly bounded RAM (cap 5,000 distinct entries).

use std::collections::HashMap;
use crate::engine::Doc;

/// Aggregated entity with frequency count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopItem {
    pub label: String,
    pub count: usize,
}

/// Which signature [`top_bytes`] aggregates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopKind {
    Errors,
    Sessions,
}

fn error_sig(text: &str) -> Option<String> {
    let upper = text.to_ascii_uppercase();
    let pos = upper.find("ERROR").or_else(|| upper.find("EXCEPTION")).or_else(|| upper.find("FATAL"))?;
    let sig: String = text.get(pos..)?.split_whitespace().take(10).collect::<Vec<_>>().join(" ");
    (!sig.is_empty()).then_some(sig)
}

fn session_sig(text: &str) -> Option<String> {
    let start = text.find('[')?;
    let end = text[start..].find(']')?;
    let inside = &text[start + 1..start + end];
    (inside.len() >= 3 && inside.len() <= 40).then(|| inside.to_string())
}

/// EXACT Top-N over the whole file (no sampling): rayon over line-aligned
/// chunks, per-chunk maps merged (distinct keys capped at 100k — documented).
/// Returns (items, lines scanned). None when cancelled.
pub fn top_bytes(
    data: &[u8],
    enc: crate::engine::decode::Encoding,
    bom: usize,
    kind: TopKind,
    limit: usize,
    cancel: &std::sync::atomic::AtomicBool,
) -> Option<(Vec<TopItem>, u64)> {
    use rayon::prelude::*;
    use std::sync::atomic::Ordering;
    const CAP: usize = 100_000;
    let wide = enc.is_wide();
    let le = enc == crate::engine::decode::Encoding::Utf16Le;
    let bounds = if wide {
        // UTF-16: one sequential chunk (rare; still exact).
        vec![bom.min(data.len()), data.len()]
    } else {
        crate::engine::index::line_chunks(data, bom, 8 * 1024 * 1024, None)
    };
    let sig = |t: &str| match kind {
        TopKind::Errors => error_sig(t),
        TopKind::Sessions => session_sig(t),
    };
    let parts: Vec<(HashMap<String, usize>, u64)> = (0..bounds.len().saturating_sub(1))
        .into_par_iter()
        .map(|i| {
            let mut m: HashMap<String, usize> = HashMap::new();
            let mut lines = 0u64;
            let chunk = &data[bounds[i]..bounds[i + 1]];
            let feed = |line: &[u8], m: &mut HashMap<String, usize>| {
                let head = &line[..line.len().min(if wide { 400 } else { 200 })];
                let text = crate::engine::decode::decode_bytes(head, enc);
                if let Some(s) = sig(&text) {
                    if let Some(c) = m.get_mut(&s) {
                        *c += 1;
                    } else if m.len() < CAP {
                        m.insert(s, 1);
                    }
                }
            };
            let mut ls = 0usize;
            if wide {
                let mut k = 0usize;
                while k + 1 < chunk.len() {
                    let nl = if le { chunk[k] == 0x0A && chunk[k + 1] == 0 } else { chunk[k] == 0 && chunk[k + 1] == 0x0A };
                    if nl {
                        feed(&chunk[ls..k], &mut m);
                        lines += 1;
                        ls = k + 2;
                    }
                    k += 2;
                }
            } else {
                for r in memchr::memchr_iter(b'\n', chunk) {
                    feed(&chunk[ls..r], &mut m);
                    lines += 1;
                    ls = r + 1;
                    if lines.is_multiple_of(65536) && cancel.load(Ordering::Relaxed) {
                        return (m, lines);
                    }
                }
            }
            if ls < chunk.len() {
                feed(&chunk[ls..], &mut m);
                lines += 1;
            }
            (m, lines)
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut total: HashMap<String, usize> = HashMap::new();
    let mut lines = 0u64;
    for (m, n) in parts {
        lines += n;
        for (k, v) in m {
            if let Some(c) = total.get_mut(&k) {
                *c += v;
            } else if total.len() < CAP {
                total.insert(k, v);
            }
        }
    }
    let mut list: Vec<TopItem> = total.into_iter().map(|(label, count)| TopItem { label, count }).collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
    list.truncate(limit);
    Some((list, lines))
}

/// Compute top N error signatures across sampled/indexed lines with memory guard.
pub fn top_errors(doc: &Doc, limit: usize) -> Vec<TopItem> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let total_lines = if doc.index.complete {
        doc.index.total_lines
    } else {
        doc.line_count_estimate()
    };
    if total_lines == 0 {
        return Vec::new();
    }

    // Step size to keep analysis under ~2 seconds on huge files
    let step = (total_lines / 50_000).max(1);
    let mut cur = 1u64;

    while cur <= total_lines {
        if let Some((text, _, _)) = doc.get_line_head(cur, 200) {
            let upper = text.to_ascii_uppercase();
            if let Some(pos) = upper
                .find("ERROR")
                .or_else(|| upper.find("EXCEPTION"))
                .or_else(|| upper.find("FATAL"))
            {
                let relevant = &text[pos..];
                // Ambil hingga 10 token setelah keyword error
                let sig: String = relevant
                    .split_whitespace()
                    .take(10)
                    .collect::<Vec<_>>()
                    .join(" ");
                if !sig.is_empty() {
                    let entry = counts.entry(sig).or_insert(0);
                    *entry += 1;
                    if counts.len() > 5000 {
                        break; // Memory guard
                    }
                }
            }
        }
        cur += step;
    }

    let mut list: Vec<TopItem> = counts
        .into_iter()
        .map(|(label, count)| TopItem { label, count })
        .collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.count));
    list.truncate(limit);
    list
}

/// Compute top N session IDs / threads across lines.
pub fn top_sessions(doc: &Doc, limit: usize) -> Vec<TopItem> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let total_lines = if doc.index.complete {
        doc.index.total_lines
    } else {
        doc.line_count_estimate()
    };
    if total_lines == 0 {
        return Vec::new();
    }

    let step = (total_lines / 50_000).max(1);
    let mut cur = 1u64;

    while cur <= total_lines {
        if let Some((text, _, _)) = doc.get_line_head(cur, 200) {
            // Find bracketed token e.g. [SESSION-123] or [thread-4]
            if let Some(start) = text.find('[') {
                if let Some(end) = text[start..].find(']') {
                    let inside = &text[start + 1..start + end];
                    if inside.len() >= 3 && inside.len() <= 40 {
                        let entry = counts.entry(inside.to_string()).or_insert(0);
                        *entry += 1;
                        if counts.len() > 5000 {
                            break;
                        }
                    }
                }
            }
        }
        cur += step;
    }

    let mut list: Vec<TopItem> = counts
        .into_iter()
        .map(|(label, count)| TopItem { label, count })
        .collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.count));
    list.truncate(limit);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_doc(text: &str) -> Doc {
        let mut p = std::env::temp_dir();
        p.push(format!("asislog-topn-test-{}.log", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
        std::fs::write(&p, text).unwrap();
        let doc = Doc::open(p.clone()).unwrap();
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(doc.sidecar_path());
        doc
    }

    #[test]
    fn empty_doc_returns_empty() {
        let text = "2026-09-04 10:00:01 INFO all good\n";
        let mut d = make_doc(text);
        let full = crate::engine::index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        assert!(top_errors(&d, 10).is_empty());
    }

    #[test]
    fn aggregates_errors_correctly() {
        let text = "2026-09-04 10:00:01 ERROR NullPointerException in service\n\
                    2026-09-04 10:00:02 INFO ok\n\
                    2026-09-04 10:00:03 ERROR NullPointerException in service\n\
                    2026-09-04 10:00:04 ERROR TimeoutException DB\n";
        let mut d = make_doc(text);
        let full = crate::engine::index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        let res = top_errors(&d, 5);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].count, 2);
        assert!(res[0].label.contains("NullPointerException"));
        assert_eq!(res[1].count, 1);
    }
}
