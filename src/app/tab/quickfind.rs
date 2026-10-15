// English comments: QuickFind (byte-level SIMD search, UTF-16 line fallback).

use super::*;

impl TabState {
    // ---- P0-5: QuickFind ----

    /// QuickFind cari berikutnya dari (baris, kolom) kini. Maju/mundur,
    /// wrap-around dengan pesan. Literal case-insensitive penuh (Unicode).
    pub(crate) fn qf_find(&mut self, forward: bool) {
        self.qf_forward = forward;
        let needle = self.qf_text.clone();
        if needle.trim().is_empty() {
            self.qf_match = None;
            return;
        }
        if !self.doc.encoding().is_wide() && self.doc.byte_len() > 0 {
            self.qf_find_bytes(&needle, forward);
            return;
        }
        self.qf_find_lines(&needle, forward);
    }

    /// Line of an absolute byte offset (checkpoint binary search + memchr
    /// count over at most one checkpoint gap). Narrow encodings only.
    fn line_of_byte(cps: &[(u64, u64)], bom: usize, data: &[u8], b: u64) -> (u64, u64) {
        let b = (b as usize).min(data.len());
        let i = cps.partition_point(|&(_, cb)| cb as usize <= b);
        let (cl, cb) = if i == 0 { (1, bom as u64) } else { cps[i - 1] };
        let cb = (cb as usize).min(b);
        let nls = memchr::memchr_iter(b'\n', &data[cb..b]).count() as u64;
        let ls = memchr::memrchr(b'\n', &data[cb..b]).map(|r| cb + r + 1).unwrap_or(cb);
        (cl + nls, ls as u64)
    }

    /// QuickFind over raw bytes (SIMD regex, Unicode case-insensitive):
    /// whole file, no per-line decode, no 500k-line cap. Forward = first
    /// match after the cursor; backward = last match before it (growing
    /// windows). Wraps around once with a message.
    fn qf_find_bytes(&mut self, needle: &str, forward: bool) {
        let Ok(re) = regex::bytes::RegexBuilder::new(&regex::escape(needle))
            .case_insensitive(true)
            .unicode(true)
            .build()
        else {
            return;
        };
        let len = self.doc.byte_len() as usize;
        let bom = self.doc.bom_len;
        // Cursor byte: after the current match (fwd) / at its start (back),
        // else the start of the selected line (fwd: its end).
        let cursor = match self.qf_match {
            Some((ln, s, e)) => {
                let ls = self.doc.line_byte_range(ln).map(|(a, _)| a).unwrap_or(bom as u64) as usize;
                if forward {
                    ls + e as usize
                } else {
                    ls + s as usize
                }
            }
            None => {
                let r = self.doc.line_byte_range(self.selected_line.max(1));
                match r {
                    Some((a, b)) => {
                        if forward {
                            b as usize
                        } else {
                            a as usize
                        }
                    }
                    None => bom,
                }
            }
        }
        .min(len);
        let cps = &self.doc.index.checkpoints;
        let found = self.doc.with_data(|data| {
            let len = len.min(data.len());
            let cursor = cursor.min(len);
            let find_fwd = |from: usize, to: usize| -> Option<(usize, usize)> {
                re.find_at(&data[..to], from).map(|m| (m.start(), m.end()))
            };
            let find_back = |before: usize, floor: usize| -> Option<(usize, usize)> {
                let mut w = 1usize << 20;
                loop {
                    let lo = before.saturating_sub(w).max(floor);
                    // Start the window at a line start so matches are whole.
                    let lo = memchr::memrchr(b'\n', &data[floor..lo]).map(|r| floor + r + 1).unwrap_or(floor);
                    let last = re.find_iter(&data[lo..before]).last().map(|m| (lo + m.start(), lo + m.end()));
                    if last.is_some() || lo <= floor {
                        return last;
                    }
                    w = w.saturating_mul(4);
                }
            };
            let bom = bom.min(len);
            let hit = if forward {
                find_fwd(cursor, len).map(|m| (m, false)).or_else(|| find_fwd(bom, cursor).map(|m| (m, true)))
            } else {
                find_back(cursor, bom).map(|m| (m, false)).or_else(|| find_back(len, cursor).map(|m| (m, true)))
            };
            hit.map(|((s, e), wrapped)| {
                let (ln, ls) = Self::line_of_byte(cps, bom, data, s as u64);
                (ln, (s as u64 - ls) as u32, (e as u64 - ls) as u32, wrapped)
            })
        });
        match found {
            Some((ln, cs, ce, wrapped)) => {
                self.qf_match = Some((ln, cs, ce));
                self.selected_line = ln;
                self.center_on_line(ln);
                self.qf_msg = if wrapped {
                    Some((
                        String::from(if forward {
                            "Sampai akhir file — kembali ke awal."
                        } else {
                            "Sampai awal file — kembali ke akhir."
                        }),
                        Instant::now(),
                    ))
                } else {
                    None
                };
            }
            None => self.qf_msg = Some((String::from("Tidak ditemukan."), Instant::now())),
        }
    }

    /// Line-based QuickFind (UTF-16 path: decode per line).
    fn qf_find_lines(&mut self, needle: &str, forward: bool) {
        let needle = needle.to_string();
        let total = if self.doc.index.complete {
            self.doc.index.total_lines
        } else {
            self.doc.line_count_estimate()
        };
        if total == 0 {
            return;
        }
        let start_line = match self.qf_match {
            Some((ln, _, _)) => {
                if forward {
                    ln
                } else {
                    ln.saturating_sub(1).max(1)
                }
            }
            None => self.selected_line.max(1),
        };
        let nl_lower = needle.to_lowercase();
        // Batasi jangkauan linear: seluruh file dengan cap iterasi.
        let cap = 500_000u64.min(total);
        let mut wrapped = false;
        let mut i = 0u64;
        let mut ln = if forward { start_line + 1 } else { start_line.saturating_sub(1) };
        if ln < 1 {
            ln = total;
            wrapped = true;
        }
        if ln > total {
            ln = 1;
            wrapped = true;
        }
        while i < cap {
            if let Some(head) = self.doc.get_line_head(ln, 16 * 1024) {
                let (text, _, _) = (head.0, head.1, head.2);
                let hay = text.to_lowercase();
                if let Some(rel) = memchr::memmem::Finder::new(nl_lower.as_bytes())
                    .find(hay.as_bytes())
                {
                    let start = rel as u32;
                    let end = (rel + nl_lower.len()) as u32;
                    self.qf_match = Some((ln, start, end));
                    self.selected_line = ln;
                    self.center_on_line(ln);
                    self.qf_msg = None;
                    return;
                }
            }
            i += 1;
            if forward {
                ln += 1;
                if ln > total {
                    if wrapped {
                        break;
                    }
                    ln = 1;
                    wrapped = true;
                    self.qf_msg = Some((String::from("Sampai akhir file — kembali ke awal."), Instant::now()));
                }
            } else {
                ln = ln.saturating_sub(1);
                if ln < 1 {
                    if wrapped {
                        break;
                    }
                    ln = total;
                    wrapped = true;
                    self.qf_msg = Some((String::from("Sampai awal file — kembali ke akhir."), Instant::now()));
                }
            }
        }
        self.qf_msg = Some((String::from("Tidak ditemukan."), Instant::now()));
    }
}
