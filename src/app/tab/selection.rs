// English comments: navigation, selection model (line / portion / multi-line drag), format detection.

use super::*;

impl TabState {
    pub(crate) fn center_on_line(&mut self, line: u64) {
        // Posisikan baris ~40% dari atas viewport (bukan paling atas)
        // agar konteks sebelum match ikut terbaca.
        let row = self.view_row_of_line(line).unwrap_or(0);
        let off = (self.last_visible.max(10) * 2 / 5).max(3);
        self.top_row = row.saturating_sub(off);
    }

    pub(crate) fn view_row_of_line(&self, line: u64) -> Option<u64> {
        // mode_lines terurut (binary search); filter_map bitmap terkompresi.
        if self.view_mode != ViewMode::All {
            return self.mode_lines.binary_search(&line).ok().map(|i| i as u64);
        }
        if self.doc.filter_active {
            self.doc.filter_map.line_to_row(line)
        } else {
            if line < 1 {
                return None;
            }
            Some(line - 1)
        }
    }

    pub(crate) fn jump_to_hit(&mut self, idx: usize) {
        if idx >= self.doc.hits.len() {
            return;
        }
        self.current_hit = Some(idx);
        let ln = self.doc.hits[idx].line;
        self.selected_line = ln;
        self.center_on_line(ln);
        self.record_nav(ln);
    }

    /// Catat lokasi ke history (maks 200; memotong cabang maju).
    pub(crate) fn record_nav(&mut self, line: u64) {
        if self.hist.last() == Some(&line) {
            return;
        }
        self.hist.truncate(self.hist_pos);
        self.hist.push(line);
        if self.hist.len() > 200 {
            self.hist.remove(0);
        }
        self.hist_pos = self.hist.len();
    }

    /// Lompat tercatat (goto, hasil, penanda, strip): pilih + pusatkan + catat.
    pub(crate) fn nav_to(&mut self, line: u64) {
        self.selected_line = line;
        self.center_on_line(line);
        self.record_nav(line);
    }

    /// History maju/mundur tanpa mencatat (Alt+Left/Right).
    pub(crate) fn go_hist(&mut self, back: bool) -> bool {
        if self.hist.is_empty() {
            return false;
        }
        if back {
            if self.hist_pos <= 1 {
                return false;
            }
            self.hist_pos -= 1;
        } else if self.hist_pos < self.hist.len() {
            self.hist_pos += 1;
        } else {
            return false;
        }
        let ln = self.hist[self.hist_pos - 1];
        self.selected_line = ln;
        self.center_on_line(ln);
        true
    }

    /// Penanda sebelumnya/berikutnya (Alt+Up/Down).
    pub(crate) fn go_mark(&mut self, prev: bool) -> bool {
        if self.doc.bookmarks.is_empty() {
            return false;
        }
        let cur = self.selected_line;
        let target = if prev {
            self.doc
                .bookmarks
                .iter()
                .rev()
                .find(|b| b.line < cur)
                .or_else(|| self.doc.bookmarks.iter().last())
        } else {
            self.doc
                .bookmarks
                .iter()
                .find(|b| b.line > cur)
                .or_else(|| self.doc.bookmarks.first())
        };
        if let Some(b) = target {
            let ln = b.line;
            self.nav_to(ln);
            true
        } else {
            false
        }
    }

    // ---- P0-2: selection helpers (single + portion + multi non-kontigu) ----

    /// Rentang baris terseleksi (asc) bila seleksi baris aktif.
    pub(crate) fn sel_range(&self) -> Option<(u64, u64)> {
        match (self.sel_anchor, self.sel_active) {
            (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }

    /// True bila ada seleksi apa pun (primer / portion / multi).
    pub(crate) fn sel_has_any(&self) -> bool {
        self.sel_anchor.is_some() || self.sel_portion.is_some() || !self.sel_extra.is_empty()
    }

    /// Semua rentang (primer + ekstra), tergabung & terurut.
    pub(crate) fn sel_all_ranges(&self) -> Vec<(u64, u64)> {
        let mut v: Vec<(u64, u64)> = Vec::new();
        if let Some((lo, hi)) = self.sel_range() {
            v.push((lo, hi));
        }
        v.extend(self.sel_extra.iter().copied());
        if v.is_empty() {
            return v;
        }
        v.sort();
        // Gabung tumpang-tindih / bersebelahan.
        let mut out: Vec<(u64, u64)> = Vec::with_capacity(v.len());
        for (lo, hi) in v {
            if let Some(last) = out.last_mut()
                && lo <= last.1.saturating_add(1) {
                    last.1 = last.1.max(hi);
                    continue;
                }
            out.push((lo, hi));
        }
        out
    }

    /// Jumlah baris dalam seluruh seleksi (0 bila tak ada) — only the
    /// lines the current view shows ("Hanya cocok" / filter hide others).
    pub(crate) fn sel_line_count(&self) -> u64 {
        self.sel_all_ranges()
            .iter()
            .map(|&(lo, hi)| match self.view_lines_in(lo, hi, 50_000_000) {
                Some(v) => v.len() as u64,
                None => hi - lo + 1,
            })
            .sum()
    }

    /// Lines of [lo, hi] that the CURRENT VIEW shows, ascending; None when
    /// every line is shown (no "Hanya cocok"/marks mode, no filter).
    /// A block dragged over 3 visible hits in a filtered view used to copy
    /// every hidden line between them too — on a big log that blew the
    /// 16 MB cap, so Ctrl+C "did nothing" while a search was active.
    pub(crate) fn view_lines_in(&self, lo: u64, hi: u64, cap: usize) -> Option<Vec<u64>> {
        if self.view_mode != ViewMode::All {
            let a = self.mode_lines.partition_point(|&l| l < lo);
            let b = self.mode_lines.partition_point(|&l| l <= hi);
            return Some(self.mode_lines[a..b].iter().take(cap).copied().collect());
        }
        if self.doc.filter_active {
            return Some(
                self.doc
                    .filter_map
                    .iter()
                    .skip_while(|&l| l < lo)
                    .take_while(|&l| l <= hi)
                    .take(cap)
                    .collect(),
            );
        }
        None
    }

    /// Visible line runs: consecutive line numbers merged into (lo, hi).
    fn runs_of(lines: &[u64]) -> Vec<(u64, u64)> {
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for &l in lines {
            match runs.last_mut() {
                Some(r) if r.1 + 1 == l => r.1 = l,
                _ => runs.push((l, l)),
            }
        }
        runs
    }

    /// Text of the given lines joined by '\n' (clipboard cap). Consecutive
    /// lines are read as one span (fast for big filtered blocks).
    fn join_lines(&mut self, lines: &[u64]) -> Result<String, String> {
        let mut out = String::new();
        for (lo, hi) in Self::runs_of(lines) {
            let mut t = self.doc.copy_range_text(lo, hi)?;
            if t.ends_with('\n') {
                t.pop();
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&t);
            if out.len() > crate::engine::COPY_CAP_BYTES {
                return Err(crate::engine::copy_cap_msg(out.len() as u64));
            }
        }
        Ok(out)
    }

    /// Line ranges the selection covers AS SHOWN: visible runs in a
    /// filtered view, the raw ranges otherwise; the current line when
    /// nothing is blocked.
    pub(crate) fn sel_line_runs(&self) -> Vec<(u64, u64)> {
        let ranges = self.sel_all_ranges();
        if ranges.is_empty() {
            let ln = self.sel_portion.map(|p| p.0).unwrap_or(self.selected_line).max(1);
            return vec![(ln, ln)];
        }
        let mut out = Vec::new();
        for (lo, hi) in ranges {
            match self.view_lines_in(lo, hi, 50_000_000) {
                Some(v) => out.extend(Self::runs_of(&v)),
                None => out.push((lo, hi)),
            }
        }
        out
    }

    /// "Simpan seleksi ke file…" (Ctrl+S): no clipboard cap. Small
    /// selections are written exactly as Ctrl+C would copy them (partial
    /// first/last line, UTF-8); big ones stream the ORIGINAL bytes of the
    /// selected whole lines. Returns (lines, bytes).
    pub(crate) fn sel_save_to_file(&mut self, path: &std::path::Path) -> Result<(u64, u64), String> {
        use std::io::Write;
        let runs = self.sel_line_runs();
        let lines: u64 = runs.iter().map(|(lo, hi)| hi - lo + 1).sum();
        let f = std::fs::File::create(path).map_err(|e| format!("Gagal membuat file ekspor: {}", e))?;
        let mut w = std::io::BufWriter::with_capacity(1 << 20, f);
        let mut bytes = 0u64;
        match self.sel_copy_text() {
            Ok(text) => {
                w.write_all(text.as_bytes()).map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
                w.write_all(b"\n").map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
                bytes = text.len() as u64 + 1;
            }
            Err(_) => {
                for (lo, hi) in runs {
                    bytes += self.doc.write_range_raw(&mut w, lo, hi)?;
                }
            }
        }
        w.flush().map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
        Ok((lines, bytes))
    }

    /// Baris terpilih (seleksi berisi baris)?
    pub(crate) fn sel_contains(&self, line: u64) -> bool {
        if let Some((lo, hi)) = self.sel_range()
            && line >= lo && line <= hi {
                return true;
            }
        self.sel_extra.iter().any(|(lo, hi)| line >= *lo && line <= *hi)
    }

    /// Mulai seleksi (klik biasa): reset portion + multi, anchor = baris.
    /// Built-in log format of this file (index into `formats::FORMATS`),
    /// detected once from the first 200 lines; None = not recognized (or
    /// only the generic grammar, which has no extra columns).
    pub(crate) fn log_format_idx(&mut self) -> Option<usize> {
        if let Some(c) = self.fmt_cache {
            return c;
        }
        let mut sample = Vec::new();
        for ln in 1..=200u64 {
            match self.doc.get_line_head(ln, 2048) {
                Some((t, _, _)) => sample.push(t),
                None => break,
            }
        }
        let fmts = &crate::engine::formats::FORMATS;
        let r = crate::engine::formats::detect(&sample).map(|(i, _)| i).filter(|&i| i < fmts.len() - 1);
        if !sample.is_empty() {
            self.fmt_cache = Some(r);
        }
        r
    }

    /// Partial (start, end) char columns of `line` when it is the first or
    /// last line of an editor-style multi-line drag; None otherwise
    /// (middle lines are fully selected, other lines unselected).
    pub(crate) fn sel_stream_cols(&self, line: u64) -> Option<(u32, u32)> {
        let (ca, cb) = self.sel_cols?;
        let (a, b) = (self.sel_anchor?, self.sel_active?);
        if a == b {
            return None;
        }
        let ((lo, lo_c), (hi, hi_c)) = if a < b { ((a, ca), (b, cb)) } else { ((b, cb), (a, ca)) };
        if line == lo {
            Some((lo_c, u32::MAX))
        } else if line == hi {
            Some((0, hi_c))
        } else {
            None
        }
    }

    pub(crate) fn sel_start(&mut self, line: u64, extend: bool) {
        if !extend {
            self.sel_anchor = Some(line);
        }
        self.sel_active = Some(line);
        self.sel_portion = None;
        self.sel_cols = None;
        if !extend {
            self.sel_extra.clear();
        }
        self.selected_line = line;
    }

    /// Perluas seleksi ke baris (drag / Shift+klik / Shift+panah).
    /// Anchor = start of the current selection; with no selection yet it is
    /// the current line (last click, search hit, goto) — editor-style, so
    /// "klik baris A, Shift+klik baris B" blocks A..B. A word/portion
    /// selection is promoted to its whole line (it would otherwise win on
    /// copy and hide the block).
    pub(crate) fn sel_extend(&mut self, line: u64) {
        if let Some((pl, _, _)) = self.sel_portion.take() {
            self.sel_anchor = Some(pl);
        }
        if self.sel_anchor.is_none() {
            self.sel_anchor = Some(if self.selected_line >= 1 { self.selected_line } else { line });
        }
        self.sel_active = Some(line);
        self.sel_cols = None; // Shift+click = whole lines
        self.selected_line = line;
    }

    /// Shift+Up/Down/PgUp/PgDn: move the active end of the line selection
    /// by `delta` view rows and keep it on screen (`visible` rows).
    pub(crate) fn sel_extend_rows(&mut self, delta: i64, visible: u64) {
        let total = self.total_view_rows();
        if total == 0 {
            return;
        }
        let caret = self.sel_active.unwrap_or(self.selected_line);
        // Caret hidden by a filter / "Hanya cocok": start from the top row.
        let cur_row = self.view_row_of_line(caret).unwrap_or(self.top_row);
        let new_row = (cur_row as i64 + delta).clamp(0, total as i64 - 1) as u64;
        let Some(ln) = self.row_to_line(new_row) else { return };
        if self.sel_anchor.is_none() && self.sel_portion.is_none() {
            self.sel_anchor = Some(caret.max(1));
        }
        self.sel_extend(ln);
        let visible = visible.max(1);
        if new_row < self.top_row {
            self.top_row = new_row;
            self.doc.stick_bottom = false;
        } else if new_row >= self.top_row + visible {
            self.top_row = new_row + 1 - visible;
        }
    }

    /// Ctrl+klik: toggle satu baris ke/dari himpunan multi-seleksi.
    /// Portion ikut gugur (tak campur dengan multi). Mengembalikan true
    /// bila baris kini terseleksi.
    pub(crate) fn sel_toggle(&mut self, line: u64) -> bool {
        self.sel_portion = None;
        self.sel_cols = None;
        // Bila baris ada di primer -> keluarkan dari primer ke ekstra.
        if let Some((lo, hi)) = self.sel_range()
            && line >= lo && line <= hi {
                self.sel_extra.clear();
                if lo < line {
                    self.sel_extra.push((lo, line - 1));
                }
                if line < hi {
                    self.sel_extra.push((line + 1, hi));
                }
                self.sel_anchor = None;
                self.sel_active = None;
                self.selected_line = line;
                return false;
            }
        // Bila ada di ekstra -> keluarkan (belah bila perlu).
        if let Some(idx) = self.sel_extra.iter().position(|(lo, hi)| line >= *lo && line <= *hi) {
            let (lo, hi) = self.sel_extra.remove(idx);
            if lo < line {
                self.sel_extra.push((lo, line - 1));
            }
            if line < hi {
                self.sel_extra.push((line + 1, hi));
            }
            self.sel_extra.sort();
            self.selected_line = line;
            return false;
        }
        // Tambahkan: gabung ke primer bila bersebelahan, else ke ekstra.
        if let Some((lo, hi)) = self.sel_range() {
            if line + 1 == lo || hi + 1 == line {
                self.sel_anchor = Some(lo.min(line));
                self.sel_active = Some(hi.max(line));
                self.selected_line = line;
                return true;
            }
            self.sel_extra.push((lo, hi));
        }
        self.sel_anchor = Some(line);
        self.sel_active = Some(line);
        self.sel_extra.sort();
        // Normalisasi cepat: gabung bila ekstra kini bersebelahan.
        let merged = self.sel_all_ranges();
        self.sel_extra.clear();
        if merged.len() > 1 {
            // Primer = rentang yang memuat `line`, sisanya ekstra.
            for (lo, hi) in merged {
                if line >= lo && line <= hi {
                    self.sel_anchor = Some(lo);
                    self.sel_active = Some(hi);
                } else {
                    self.sel_extra.push((lo, hi));
                }
            }
        }
        self.selected_line = line;
        true
    }

    /// Batalkan seluruh seleksi.
    pub(crate) fn sel_clear(&mut self) {
        self.sel_anchor = None;
        self.sel_active = None;
        self.sel_portion = None;
        self.sel_cols = None;
        self.sel_extra.clear();
    }

    /// Salin teks seleksi (portion / multi / baris penuh / baris aktif).
    pub(crate) fn sel_copy_text(&mut self) -> Result<String, String> {
        // Portion select menang: satu baris sebagian.
        if let Some((ln, cs, ce)) = self.sel_portion {
            let text = self.doc.get_line_text(ln).unwrap_or_default();
            let chars: Vec<char> = text.chars().collect();
            let a = (cs as usize).min(chars.len());
            let b = (ce as usize).min(chars.len());
            let (lo, hi) = (a.min(b), a.max(b));
            let out: String = chars[lo..hi].iter().collect();
            return Ok(out);
        }
        // Filtered view ("Hanya cocok" / filter / marks): copy exactly the
        // blocked rows that are visible, whole lines, nothing hidden.
        if self.sel_has_any() {
            let ranges = self.sel_all_ranges();
            let mut lines: Vec<u64> = Vec::new();
            let mut filtered = false;
            for &(lo, hi) in &ranges {
                if let Some(v) = self.view_lines_in(lo, hi, 50_000_000) {
                    filtered = true;
                    lines.extend(v);
                } else {
                    break;
                }
            }
            if filtered {
                return self.join_lines(&lines);
            }
        }
        // Editor-style multi-line drag: partial first/last line. The block
        // is read as ONE span, then the first/last line are trimmed.
        if let (Some((ca, cb)), Some(a), Some(b), true) =
            (self.sel_cols, self.sel_anchor, self.sel_active, self.sel_extra.is_empty())
            && a != b {
                let ((lo, lo_c), (hi, hi_c)) = if a < b { ((a, ca), (b, cb)) } else { ((b, cb), (a, ca)) };
                let mut all = self.doc.copy_range_text(lo, hi)?;
                if all.ends_with('\n') {
                    all.pop();
                }
                let first_end = all.find('\n').unwrap_or(all.len());
                let last_start = all.rfind('\n').map(|i| i + 1).unwrap_or(0);
                let first: String = all[..first_end].chars().skip(lo_c as usize).collect();
                let last: String = all[last_start..].chars().take(hi_c as usize).collect();
                let mut out = String::with_capacity(all.len());
                out.push_str(&first);
                if first_end < last_start {
                    out.push_str(&all[first_end..last_start]);
                } else {
                    out.push('\n');
                }
                out.push_str(&last);
                return Ok(out);
            }
        let ranges = self.sel_all_ranges();
        if ranges.is_empty() {
            // Fallback: baris aktif (no trailing newline, like a block).
            let mut s = self.doc.copy_range_text(self.selected_line, self.selected_line)?;
            if s.ends_with('\n') {
                s.pop();
            }
            return Ok(s);
        }
        if ranges.len() == 1 {
            // No trailing newline: pasting a blocked line must not add an
            // empty line after it.
            let mut s = self.doc.copy_range_text(ranges[0].0, ranges[0].1)?;
            if s.ends_with('\n') {
                s.pop();
            }
            return Ok(s);
        }
        let mut out = String::new();
        for (i, (lo, hi)) in ranges.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&self.doc.copy_range_text(*lo, *hi)?);
            if out.len() > crate::engine::COPY_CAP_BYTES {
                return Err(crate::engine::copy_cap_msg(out.len() as u64));
            }
        }
        Ok(out)
    }

    /// Select word di sekitar kolom (double-click): portion select.
    pub(crate) fn sel_word_at(&mut self, line: u64, col_char: u32) {
        self.sel_cols = None;
        let Some(text) = self.doc.get_line_text(line) else { return };
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return;
        }
        let i = (col_char as usize).min(chars.len() - 1);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        if !is_word(chars[i]) {
            // Tanda baca/spasi: pilih karakter tunggal itu.
            self.sel_portion = Some((line, i as u32, i as u32 + 1));
            self.sel_extra.clear();
            return;
        }
        let mut a = i;
        while a > 0 && is_word(chars[a - 1]) {
            a -= 1;
        }
        let mut b = i;
        while b + 1 < chars.len() && is_word(chars[b + 1]) {
            b += 1;
        }
        self.sel_portion = Some((line, a as u32, b as u32 + 1));
        self.sel_extra.clear();
        self.selected_line = line;
    }
}
