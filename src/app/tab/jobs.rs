// English comments: search / filter / export jobs and channel polling.

use super::*;

impl TabState {
    /// Cancel a running search worker for real: bump the generation (late
    /// batches are dropped in poll_channels) and raise the cancel flag so
    /// the thread exits at the next chunk boundary. Query/results untouched.
    pub(crate) fn cancel_search_worker(&mut self) {
        self.doc.search_gen += 1;
        self.gen_shared.store(self.doc.search_gen, Ordering::Relaxed);
        self.search_cancel.store(true, Ordering::Relaxed);
        self.doc.search_in_progress = false;
        self.debounce_at = None;
    }

    /// Full search reset for the × buttons: real worker cancel (above) plus
    /// clearing query, results, and selection state.
    pub(crate) fn clear_search(&mut self) {
        self.cancel_search_worker();
        self.search_text.clear();
        self.last_searched.clear();
        self.regex_complex = false;
        self.kept_view = None;
        self.doc.hits.clear();
        self.doc.search_error = None;
        self.current_hit = None;
        self.search_grand_total = 0;
        self.merge_base = 0;
        self.search_page_active = false;
        self.page_base = 0;
        self.results_collapsed = true;
        self.refresh_mode_map();
    }

    /// Pin the finished live results as a named snapshot (keep results,
    /// klogg parity): the frozen copy survives query changes, rotation
    /// clears it (line numbers would lie). Oldest drops past MAX_KEPT.
    pub(crate) fn keep_results(&mut self, name: String) -> Result<(), &'static str> {
        if self.doc.hits.is_empty() {
            return Err("empty");
        }
        if self.kept.len() >= MAX_KEPT {
            self.kept.remove(0);
            if let Some(v) = self.kept_view.as_mut() {
                *v = v.saturating_sub(1);
            }
        }
        let title = if name.trim().is_empty() {
            format!(
                "{} · {}",
                self.search_text.chars().take(30).collect::<String>(),
                self.doc.hits.len()
            )
        } else {
            name
        };
        self.kept.push(KeptResult {
            name: title,
            query: self.search_text.clone(),
            hits: self.doc.hits.clone(),
        });
        self.kept_view = Some(self.kept.len() - 1);
        Ok(())
    }

    /// Drop a snapshot; a viewed one falls back to live results.
    pub(crate) fn drop_kept(&mut self, idx: usize) {
        if idx >= self.kept.len() {
            return;
        }
        self.kept.remove(idx);
        match self.kept_view {
            Some(v) if v == idx => self.kept_view = None,
            Some(v) if v > idx => self.kept_view = Some(v - 1),
            _ => {}
        }
    }

    pub(crate) fn start_search(&mut self, history: &mut Vec<HistEntry>) {
        use crate::engine::query;
        let q = self.search_text.clone();
        self.last_searched = q.clone();
        self.debounce_at = None;
        if q.trim().is_empty() {
            self.doc.hits.clear();
            self.doc.search_error = None;
            self.doc.search_in_progress = false;
            self.current_hit = None;
            self.search_grand_total = 0;
            self.merge_base = 0;
            self.search_page_active = false;
            self.page_base = 0;
            self.results_collapsed = true;
            self.refresh_mode_map();
            return;
        }
        // Catat ke history global (dedupe + batas di dalam).
        crate::store::push_history(
            history,
            HistEntry {
                query: q.clone(),
                regex: self.regex_on,
                case_sensitive: self.case_sensitive,
            },
        );
        self.doc.search_gen += 1;
        let generation = self.doc.search_gen;
        self.gen_shared.store(generation, Ordering::Relaxed);
        self.search_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        self.doc.hits.clear();
        // Kueri baru = kembali ke live; snapshot tersimpan tidak ikut berubah.
        self.kept_view = None;
        self.refresh_mode_map();
        self.doc.search_truncated = false;
        self.doc.search_error = None;
        self.doc.search_in_progress = true;
        self.current_hit = None;
        self.search_scanned = 0;
        self.search_started = Some(std::time::Instant::now());
        self.search_total = self.doc.size;
        self.search_grand_total = 0;
        self.merge_base = 0;
        self.search_page_active = false;
        self.page_base = 0;
        // Cache: pola sama + revisi file sama = instan.
        let bool_mode = !self.regex_on && query::is_boolean_query(&q);
        // Cakupan baris -> interval byte via checkpoint (None bila belum petakan).
        let scope_bytes = self.scope.and_then(|(a, b)| {
            let (s, _) = self.doc.line_byte_range(a)?;
            let (_, e) = self.doc.line_byte_range(b)?;
            Some((s, e))
        });
        let key = CacheKey {
            query: q.clone(),
            regex: self.regex_on,
            case_sensitive: self.case_sensitive,
            boolean: bool_mode,
            scope: self.scope,
            rev: self.file_rev(),
        };
        if let Some(hits) = self.search_cache.get(&key) {
            self.doc.hits = hits;
            self.doc.search_in_progress = false;
            self.search_scanned = self.doc.size;
            // Cache only stores complete (non-truncated) results, so the
            // exact total equals the stored hit count here.
            self.search_grand_total = self.doc.hits.len() as u64;
            self.current_hit = Some(0);
            self.results_collapsed = false;
            self.doc.status = String::from("Hasil dari cache (pola sama).");
            if !self.doc.hits.is_empty() {
                let ln = self.doc.hits[0].line;
                self.selected_line = ln;
                self.center_on_line(ln);
            }
            return;
        }
        self.pending_key = Some(key);
        // Label mode jujur: pola kompleks terdeteksi saat mulai (compile
        // <1ms), worker memakai jalur fancy sekuensial untuknya.
        self.regex_complex = self.regex_on
            && crate::engine::search::is_complex_regex(&q, self.case_sensitive);
        if bool_mode {
            match query::parse_query(&q) {
                Ok(ast) => spawn_bool_search(
                    SearchJobParams {
                        path: self.doc.path.clone(),
                        generation,
                        gen_shared: self.gen_shared.clone(),
                        tx,
                        cancel,
                    },
                    ast,
                    self.doc.encoding(),
                    self.doc.bom_len,
                    self.case_sensitive,
                    self.scope,
                    None,
                ),
                Err(e) => {
                    self.doc.search_error = Some(e);
                    self.doc.search_in_progress = false;
                }
            }
            return;
        }
        spawn_search(
            SearchJobParams {
                path: self.doc.path.clone(),
                generation,
                gen_shared: self.gen_shared.clone(),
                tx,
                cancel,
            },
            q,
            self.regex_on,
            self.case_sensitive,
            scope_bytes,
            None,
            self.doc.encoding(),
            self.doc.bom_len,
        );
    }

    /// Load the next result page past the display cap ("next page"
    /// button, F3 at the last stored hit). Re-scans from the line after
    /// the last stored hit with the SAME query/mode/scope; batches append
    /// in order, so RAM stays bounded to one page per click while every
    /// one of the (exact, known) grand_total matches becomes explorable.
    /// Returns false when there is nothing more to load.
    pub(crate) fn continue_search_page(&mut self) -> bool {
        use crate::engine::query;
        if self.doc.search_in_progress || self.search_text.trim().is_empty() {
            return false;
        }
        if !self.doc.search_truncated || self.doc.hits.is_empty() {
            return false;
        }
        if (self.doc.hits.len() as u64) >= self.search_grand_total {
            self.doc.search_truncated = false;
            return false;
        }
        let last_line = match self.doc.hits.last() {
            Some(h) => h.line,
            None => return false,
        };
        // Anchor: exact byte start of the next line via the sparse index.
        // None = past EOF (file shrank since): nothing more to load.
        let (sb, sl) = match self.doc.line_byte_range(last_line + 1) {
            Some((s, _)) => (s, last_line + 1),
            None => {
                self.doc.search_truncated = false;
                return false;
            }
        };
        let q = self.search_text.clone();
        // Fresh generation (page 1 is done; no stragglers), same merge
        // mechanics as a fresh search — results APPEND to stored hits.
        self.doc.search_gen += 1;
        let generation = self.doc.search_gen;
        self.gen_shared.store(generation, Ordering::Relaxed);
        self.search_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        self.page_base = self.doc.hits.len();
        self.search_page_active = true;
        self.doc.search_truncated = true; // recomputed exact at page done
        self.doc.search_error = None;
        self.doc.search_in_progress = true;
        self.search_scanned = sb;
        self.search_total = self.doc.size;
        // Re-arm the cache key: a page completing the set is cacheable.
        let bool_mode = !self.regex_on && query::is_boolean_query(&q);
        self.pending_key = Some(CacheKey {
            query: q.clone(),
            regex: self.regex_on,
            case_sensitive: self.case_sensitive,
            boolean: bool_mode,
            scope: self.scope,
            rev: self.file_rev(),
        });
        let scope_bytes = self.scope.and_then(|(a, b)| {
            let (s, _) = self.doc.line_byte_range(a)?;
            let (_, e) = self.doc.line_byte_range(b)?;
            Some((s, e))
        });
        let seek = Some((sb, sl));
        self.regex_complex = self.regex_on
            && crate::engine::search::is_complex_regex(&q, self.case_sensitive);
        if bool_mode {
            match query::parse_query(&q) {
                Ok(ast) => spawn_bool_search(
                    SearchJobParams {
                        path: self.doc.path.clone(),
                        generation,
                        gen_shared: self.gen_shared.clone(),
                        tx,
                        cancel,
                    },
                    ast,
                    self.doc.encoding(),
                    self.doc.bom_len,
                    self.case_sensitive,
                    self.scope,
                    seek,
                ),
                Err(e) => {
                    self.doc.search_error = Some(e);
                    self.doc.search_in_progress = false;
                    self.search_page_active = false;
                }
            }
            return true;
        }
        spawn_search(
            SearchJobParams {
                path: self.doc.path.clone(),
                generation,
                gen_shared: self.gen_shared.clone(),
                tx,
                cancel,
            },
            q,
            self.regex_on,
            self.case_sensitive,
            scope_bytes,
            seek,
            self.doc.encoding(),
            self.doc.bom_len,
        );
        true
    }

    pub(crate) fn start_filter(&mut self, query: String) {
        // A superseding filter (or clear) retires the running worker first.
        self.filter_cancel.store(true, Ordering::Relaxed);
        self.filter_rx = None;
        let f = parse_filter(&query, self.case_sensitive);
        self.doc.filter = f.clone();
        self.range_applied = None;
        if f.is_empty() {
            self.doc.filter_active = false;
            self.doc.filter_map.clear();
            self.top_row = 0;
            self.doc.status = String::from("Filter dikosongkan — menampilkan semua baris.");
            return;
        }
        self.doc.filter_active = false; // aktif setelah selesai
        self.doc.status = String::from("Memfilter…");
        let cancel = Arc::new(AtomicBool::new(false));
        self.filter_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.filter_rx = Some(rx);
        spawn_filter(
            self.doc.path.clone(),
            self.doc.encoding(),
            self.doc.bom_len,
            f,
            tx,
            None,
            cancel,
        );
        self.top_row = 0;
    }

    /// Jangkar pindai ekor follow: (byte_mulai, nomor_baris_mulai).
    /// old_bytes = ukuran sebelum append, old_lines = jumlah baris lama
    /// (butuh indeks komplet). Byte mulai = awal baris yang mengandung
    /// old_bytes (mundur ke \n sebelumnya, maks 64 KiB) agar match yang
    /// melintasi titik append tetap ketemu; nomornya = baris itu.
    /// None bila tak bisa dijangkar aman (indeks belum komplet / baris
    /// pembuka > 64 KiB) — penelepon memakai fallback.
    fn tail_anchor(&self, old_bytes: u64, old_lines: u64) -> Option<(u64, u64)> {
        if !self.doc.index.complete || old_lines < 1 {
            return None;
        }
        if old_bytes == 0 {
            return Some((0, 1));
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&self.doc.path).ok()?;
        // Apakah file lama diakhiri newline? Baca 1 byte di old_bytes-1.
        let ends_nl = if old_bytes > 0 {
            f.seek(SeekFrom::Start(old_bytes - 1)).is_ok()
                && {
                    let mut b = [0u8; 1];
                    f.read_exact(&mut b).is_ok() && b[0] == b'\n'
                }
        } else {
            true
        };
        if ends_nl {
            return Some((old_bytes, old_lines + 1));
        }
        // Lanjutkan baris lama yang terpotong: mundur ke awal barisnya.
        let back = old_bytes.min(64 * 1024);
        let mut buf = vec![0u8; back as usize];
        f.seek(SeekFrom::Start(old_bytes - back)).ok()?;
        f.read_exact(&mut buf).ok()?;
        // Baris pembuka raksasa (>64 KiB tanpa newline): serahkan ke fallback.
        buf.iter()
            .rposition(|&b| b == b'\n')
            .map(|i| (old_bytes - back + i as u64 + 1, old_lines))
    }

    /// Pindai ulang HANYA ekor yang baru di-append (follow): seek worker ke
    /// jangkar, gen SAMA sehingga batch bergabung ke hasil lama (tetap
    /// terurut: nomor baris ekor selalu terbesar). Tanpa riwayat, tanpa
    /// lompat, tanpa tulis cache. Hit pada baris jangkar yang terpotong
    /// ditulis ulang (dihapus dulu) agar tak dobel.
    pub(crate) fn refresh_search_tail(&mut self, old_bytes: u64, old_lines: u64) {
        if self.search_text.trim().is_empty() || self.doc.search_in_progress {
            return;
        }
        if self.doc.hits.len() >= search::effective_max_hits() {
            self.doc.search_truncated = true;
            return;
        }
        let Some((sb, sl)) = self.tail_anchor(old_bytes, old_lines) else {
            return;
        };
        // Tulis ulang baris jangkar (kasus ekor lanjutan tanpa \n).
        // Grand-total base: keep the exact count minus the rewritten
        // anchor hits (the tail worker re-emits that line, counted once
        // in its own job total).
        let anchor_hits = self.doc.hits.iter().filter(|h| h.line == sl).count() as u64;
        self.merge_base = self.search_grand_total.saturating_sub(anchor_hits);
        self.doc.hits.retain(|h| h.line != sl);
        self.current_hit = None;
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        self.search_merge_quiet = true;
        self.doc.search_in_progress = true;
        let generation = self.doc.search_gen; // gen sama: batch bergabung
        let cancel = self.search_cancel.clone();
        let params = SearchJobParams {
            path: self.doc.path.clone(),
            generation,
            gen_shared: self.gen_shared.clone(),
            tx,
            cancel,
        };
        let q = self.search_text.clone();
        let seek = Some((sb, sl));
        // Catatan: cakupan (scope) pencarian pengguna diabaikan untuk ekor:
        // append selalu di luar cakupan lama, dan hasil lama di luar
        // cakupan tetap dipertahankan.
        if !self.regex_on && crate::engine::query::is_boolean_query(&q) {
            match crate::engine::query::parse_query(&q) {
                Ok(ast) => spawn_bool_search(
                    params,
                    ast,
                    self.doc.encoding(),
                    self.doc.bom_len,
                    self.case_sensitive,
                    None,
                    seek,
                ),
                Err(e) => {
                    self.doc.search_error = Some(e);
                    self.doc.search_in_progress = false;
                    self.search_merge_quiet = false;
                }
            }
            return;
        }
        spawn_search(
            params,
            q,
            self.regex_on,
            self.case_sensitive,
            None,
            seek,
            self.doc.encoding(),
            self.doc.bom_len,
        );
    }

    /// Pindai ulang filter HANYA untuk ekor (gabung ke filter_map lama yang
    /// tetap terurut). Prasyarat sama seperti search ekor.
    pub(crate) fn refresh_filter_tail(&mut self, old_bytes: u64, old_lines: u64) {
        if self.doc.filter.is_empty() || self.filter_rx.is_some() {
            return;
        }
        let Some((sb, sl)) = self.tail_anchor(old_bytes, old_lines) else {
            return;
        };
        self.doc.filter_map.remove(sl);
        // Retire the previous tail worker first (same rule as start_filter:
        // a superseded scan must stop, not burn to completion unread).
        self.filter_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.filter_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.filter_rx = Some(rx);
        self.filter_append = true;
        self.doc.status = String::from("Filter: memindai baris baru…");
        spawn_filter(
            self.doc.path.clone(),
            self.doc.encoding(),
            self.doc.bom_len,
            self.doc.filter.clone(),
            tx,
            Some((sb, sl)),
            cancel,
        );
    }

    /// Mulai ekspor hasil ke thread latar (UI tak beku): snapshot input,
    /// progres mengalir ke status bar, selesai menutup dialog. Menolak bila
    /// ekspor lain masih berjalan di tab ini.
    pub(crate) fn start_export(
        &mut self,
        out: PathBuf,
        context: usize,
        ticket: bool,
        query: String,
    ) {
        if self.export_rx.is_some() {
            self.doc.status =
                String::from("Ekspor masih berjalan; tunggu selesai atau Batalkan.");
            return;
        }
        if self.doc.hits.is_empty() {
            self.doc.status = String::from("Tidak ada hasil untuk diekspor.");
            return;
        }
        let total_lines = if self.doc.index.complete {
            self.doc.index.total_lines
        } else {
            self.doc.line_count_estimate()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.export_cancel = cancel.clone();
        let job = ExportJob {
            src: self.doc.path.clone(),
            out,
            hits: self.doc.hits.clone(),
            context,
            query,
            file_name: self.doc.file_name.clone(),
            checkpoints: self.doc.index.checkpoints.clone(),
            total_lines,
            encoding: self.doc.encoding(),
            bom_len: self.doc.bom_len,
            ticket,
        };
        let (tx, rx) = mpsc::channel();
        self.export_rx = Some(rx);
        spawn_export(job, tx, cancel);
        self.doc.status = String::from("Mengekspor di latar…");
    }

    /// Ekspor-streaming SEMUA baris cocok dari query kini, tanpa batas tampil
    /// (viewport boleh terpangkas, file ekspor tidak). O(chunk) RAM.
    pub(crate) fn start_export_search(&mut self, out: PathBuf) {
        if self.export_rx.is_some() {
            self.doc.status =
                String::from("Ekspor masih berjalan; tunggu selesai atau Batalkan.");
            return;
        }
        if self.search_text.trim().is_empty() {
            self.doc.status = String::from("Query kosong — isi kolom Cari dulu.");
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.export_cancel = cancel.clone();
        let job = ExportSearchJob {
            src: self.doc.path.clone(),
            out,
            query: self.search_text.clone(),
            regex_on: self.regex_on,
            case_sensitive: self.case_sensitive,
            encoding: self.doc.encoding(),
            bom_len: self.doc.bom_len,
        };
        let (tx, rx) = mpsc::channel();
        self.export_rx = Some(rx);
        spawn_export_search(job, tx, cancel);
        self.doc.status = String::from("Mengekspor streaming di latar…");
    }

    pub(crate) fn poll_channels(&mut self) {
        self.poll_jump();
        // Index updates
        if let Some(rx) = &self.index_rx {
            while let Ok(u) = rx.try_recv() {
                match u {
                    IndexUpdate::Partial { delta, lines_so_far, progress } => {
                        self.doc.apply_index_delta(&delta, lines_so_far, progress);
                    }
                    IndexUpdate::Done(idx) => {
                        // File grew while indexing (follow): index only the
                        // new tail instead of restarting from byte 0.
                        let (ib, il) = (idx.total_bytes, idx.total_lines);
                        if ib > 0 && il > 0 && ib < self.doc.byte_len() {
                            self.doc.index = idx;
                            self.doc.index_tail(ib, il);
                            let full = self.doc.index.clone();
                            self.doc.apply_index(full);
                        } else {
                            self.doc.apply_index(idx);
                        }
                    }
                }
            }
            if self.doc.index.complete {
                self.index_rx = None;
            }
        }
        // Search batches
        if let Some(rx) = &self.search_rx {
            let mut done = false;
            let mut any = false;
            while let Ok(m) = rx.try_recv() {
                any = true;
                if m.generation != self.doc.search_gen {
                    continue; // hasil lama, buang
                }
                if let Some(e) = m.error {
                    self.doc.search_error = Some(e);
                    self.doc.search_in_progress = false;
                    done = true;
                    break;
                }
                self.search_scanned = m.scanned;
                self.search_total = m.total;
                // Exact total: fresh jobs overwrite; quiet tail merges add
                // onto the base captured at refresh start (tail jobs count
                // the tail only); continuation pages keep the first-page
                // exact value (page jobs count their own scope only).
                if self.search_merge_quiet {
                    self.search_grand_total = self.merge_base.saturating_add(m.grand_total);
                } else if !self.search_page_active {
                    self.search_grand_total = m.grand_total;
                }
                let was_empty = self.doc.hits.is_empty();
                self.doc.hits.extend(m.batch);
                // Hit pertama masuk: buka panel hasil langsung (tak perlu tunggu selesai).
                if was_empty && !self.doc.hits.is_empty() {
                    self.results_collapsed = false;
                }
                if m.truncated {
                    self.doc.search_truncated = true;
                }
                if m.done {
                    self.doc.search_in_progress = false;
                    done = true;
                }
            }
            let _ = any;
            if done {
                self.search_rx = None;
                // Continuation page finished: exact set complete when the
                // stored count finally reaches the known grand total.
                let was_page = self.search_page_active;
                if was_page {
                    self.search_page_active = false;
                    if self.doc.search_error.is_none()
                        && (self.doc.hits.len() as u64) >= self.search_grand_total
                    {
                        self.doc.search_truncated = false;
                    }
                }
                // Simpan hasil lengkap ke cache (pola ulang = instan).
                if self.doc.search_error.is_none() && !self.doc.search_truncated {
                    if let Some(key) = self.pending_key.take() {
                        self.search_cache.put(key, self.doc.hits.clone());
                    }
                } else {
                    self.pending_key = None;
                }
                self.refresh_mode_map();
                // Gabungan ekor follow: diam-diam (tanpa lompat/panel/cache).
                if self.search_merge_quiet {
                    self.search_merge_quiet = false;
                } else if self.doc.search_error.is_none() && !self.doc.hits.is_empty() {
                    // Fresh search: lompat ke hasil pertama. Page: lompat
                    // ke hasil pertama HALAMAN ini (jangan yank ke atas).
                    let target = if was_page {
                        self.page_base.min(self.doc.hits.len().saturating_sub(1))
                    } else {
                        0
                    };
                    self.current_hit = Some(target);
                    // Ada hasil: buka panel hasil otomatis.
                    self.results_collapsed = false;
                    // lompat ke hasil target
                    let ln = self.doc.hits[target].line;
                    self.selected_line = ln;
                    self.center_on_line(ln);
                }
            }
        }
        // Filter result (exact counts: the worker streams into a roaring
        // bitmap with no match cap, so nothing here is truncated).
        if let Some(rx) = &self.filter_rx
            && let Ok(map) = rx.try_recv() {
                if self.filter_append {
                    // Gabungan ekor: filter_map lama tetap terurut, ekor
                    // bernomor lebih besar -> extend + posisi dipertahankan.
                    self.filter_append = false;
                    let added = map.len();
                    self.doc.filter_map.absorb(map);
                    self.doc.filter_active = true;
                    self.doc.status = format!(
                        "Filter: {} baris cocok (+{} baru).",
                        format_count(self.doc.filter_map.len()),
                        format_count(added),
                    );
                } else {
                    self.doc.filter_map = map;
                    self.doc.filter_active = true;
                    self.top_row = 0;
                    self.doc.status = format!(
                        "Filter aktif: {} baris cocok.",
                        format_count(self.doc.filter_map.len())
                    );
                }
                self.filter_rx = None;
            }
        // Export latar: progres + selesai/gagal.
        if let Some(rx) = &self.export_rx {
            while let Ok(m) = rx.try_recv() {
                if let Some(e) = m.error {
                    self.doc.status = e;
                    self.export_rx = None;
                    break;
                }
                if m.done {
                    self.doc.status = if m.ticket {
                        format!(
                            "Tiket ({} baris konteks) disimpan ke {}.",
                            m.context,
                            m.out.display()
                        )
                    } else {
                        format!(
                            "Diekspor {} baris ke {}.",
                            format_count(m.written),
                            m.out.display()
                        )
                    };
                    self.export_open = false;
                    self.export_rx = None;
                    break;
                }
                if m.total_hits == 0 {
                    // Ekspor-streaming: total tak diketahui di muka.
                    self.doc.status = format!(
                        "Mengekspor streaming: {} ditulis…",
                        format_count(m.written),
                    );
                } else {
                    self.doc.status = format!(
                        "Mengekspor {} / {} hasil…",
                        format_count(m.written),
                        format_count(m.total_hits as u64),
                    );
                }
            }
        }
        // Marker ERROR/WARN + histogram selesai.
        if let Some(rx) = &self.marker_rx {
            while let Ok((bits, size, hist)) = rx.try_recv() {
                self.marker_bits = Some(bits);
                self.marker_size = size;
                self.time_hist = hist;
            }
            if self.marker_bits.is_some() {
                self.marker_rx = None;
            }
        }
        // Indeks selesai & peta marker usang/belum ada -> pindai bucket latar.
        // (Hanya bila selisih ukuran > 64 MB agar append kecil tak memicu pindaian ulang.)
        if self.doc.index.complete && self.marker_rx.is_none() {
            let stale = match &self.marker_bits {
                None => true,
                Some(_) => self.doc.size.saturating_sub(self.marker_size) > 64 * 1024 * 1024,
            };
            if stale {
                self.marker_cancel.store(false, Ordering::Relaxed);
                let cancel = Arc::new(AtomicBool::new(false));
                self.marker_cancel = cancel.clone();
                let (tx, rx) = mpsc::channel();
                self.marker_rx = Some(rx);
                spawn_marker_scan(self.doc.path.clone(), self.doc.size, tx, cancel);
            }
        }
    }
}
