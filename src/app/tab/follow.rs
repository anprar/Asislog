// English comments: follow/tail polling, rotation, indexer restart, time jumps.

use super::*;

impl TabState {
    /// Start a timestamp jump to the first line with stamp >= `target`.
    pub(crate) fn start_time_jump(&mut self, target: i64) {
        self.spawn_jump(target, None, JumpKind::Goto);
    }

    /// Start a time-window filter [t0, t1].
    pub(crate) fn start_time_range(&mut self, t0: i64, t1: i64, label: String) {
        self.spawn_jump(t0, Some(t1), JumpKind::Range { label });
    }

    fn spawn_jump(&mut self, t0: i64, t1: Option<i64>, kind: JumpKind) {
        if let Some(j) = &self.jump_job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        let Some(mm) = self.doc.mmap_arc() else {
            self.doc.status = String::from("File kosong.");
            return;
        };
        let (enc, bom) = (self.doc.encoding(), self.doc.bom_len);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                use crate::engine::timejump;
                let r = match t1 {
                    None => timejump::find_at_or_after(&mm, enc, bom, t0, &cancel).map(|a| (a, a)),
                    Some(t1) => timejump::range_bytes(&mm, enc, bom, t0, t1, &cancel),
                };
                let _ = tx.send(r);
            });
        }
        self.doc.status = String::from("Mencari cap waktu di latar…");
        self.jump_job = Some(JumpJob { rx, kind, cancel });
    }

    /// Apply a finished jump job (called from poll_channels).
    pub(super) fn poll_jump(&mut self) {
        let Some(job) = &self.jump_job else { return };
        let r = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        let Some(job) = self.jump_job.take() else { return };
        match (job.kind, r) {
            (JumpKind::Goto, Some((a, _))) => {
                let ln = self.doc.line_of_byte(a as u64);
                self.nav_to(ln);
                self.goto_open = false;
                self.goto_msg.clear();
                self.doc.status = format!("Lompat ke cap waktu: baris {}.", format_count(ln));
            }
            (JumpKind::Goto, None) => {
                self.goto_msg = String::from("Cap waktu tidak ditemukan.");
                self.doc.status = self.goto_msg.clone();
            }
            (JumpKind::Range { label }, Some((a, b))) => {
                let lo = self.doc.line_of_byte(a as u64);
                let hi = if (b as u64) >= self.doc.byte_len() {
                    if self.doc.index.complete {
                        self.doc.index.total_lines
                    } else {
                        self.doc.line_of_byte(self.doc.byte_len().saturating_sub(1))
                    }
                } else {
                    self.doc.line_of_byte(b as u64).saturating_sub(1)
                }
                .max(lo);
                self.doc.filter_map = crate::engine::LineSet::from_range(lo, hi);
                self.doc.filter_active = true;
                self.doc.filter = parse_filter("", self.case_sensitive);
                self.doc.filter.raw = label;
                self.top_row = 0;
                self.nav_to(lo);
                self.doc.status = format!("Rentang waktu: {} baris.", format_count(hi - lo + 1));
            }
            (JumpKind::Range { .. }, None) => {
                self.doc.status = String::from("Rentang kosong pada file ini.");
            }
        }
    }

    /// Cancel any running indexer and start a fresh one when the doc index
    /// is incomplete (encoding change, reopen). No-op for complete indexes.
    pub(crate) fn restart_indexer(&mut self) {
        self.index_cancel.store(true, Ordering::Relaxed);
        self.index_rx = None;
        if self.doc.index.complete {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.index_cancel = cancel.clone();
        spawn_indexer(
            self.doc.path.clone(),
            self.doc.encoding(),
            self.doc.bom_len,
            self.doc.size,
            tx,
            cancel,
        );
        self.index_rx = Some(rx);
    }

    /// Shrink guard (every 100 ms, every tab): a file truncated under the
    /// mmap must be remapped before the viewport touches pages past the new
    /// EOF (SIGBUS on Linux/macOS). Cheap: one metadata call.
    fn shrink_detected(&mut self) -> bool {
        if self.doc.size == 0 || self.last_shrink_check.elapsed() < Duration::from_millis(100) {
            return false;
        }
        self.last_shrink_check = Instant::now();
        matches!(std::fs::metadata(&self.doc.path), Ok(md) if md.len() < self.doc.size)
    }

    pub(crate) fn poll_follow(&mut self) {
        // Follow on => paged backing (no long-lived mapping), off => mmap.
        self.doc.sync_backing();
        let shrunk = self.shrink_detected();
        if !self.doc.follow && !shrunk {
            return;
        }
        if !shrunk && self.last_follow_poll.elapsed() < Duration::from_millis(self.follow_ms) {
            return;
        }
        self.last_follow_poll = Instant::now();
        let cur = match load_identity(&self.doc.path) {
            Ok(c) => c,
            Err(e) => {
                self.doc.status = format!("Gagal memantau file: {}", e);
                return;
            }
        };
        let event = if shrunk {
            FollowEvent::TruncatedOrRotated
        } else {
            check_follow(self.doc.size, self.follow_fp.as_deref(), &cur)
        };
        match event {
            FollowEvent::Unchanged => {
                // Adopsi sidik (poll pertama setelah buka).
                if self.follow_fp.is_none() {
                    self.follow_fp = cur.head.clone();
                }
            }
            FollowEvent::Appended(new_size) => {
                let old_bytes = self.doc.size;
                let old_lines = if self.doc.index.complete {
                    self.doc.index.total_lines
                } else {
                    0
                };
                match self.doc.remap() {
                    Ok(()) => {
                        // Revisi file berubah -> cache pencarian gugur.
                        self.search_cache.clear();
                        if self.doc.index.complete && old_lines > 0 {
                            self.doc.index_tail(old_bytes, old_lines);
                            let added = self.doc.index.total_lines.saturating_sub(old_lines);
                            if added > 0 {
                                self.follow_note = Some((
                                    format!("+{} baris baru", format_count(added)),
                                    Instant::now(),
                                ));
                            }
                        } else if self.index_rx.is_none() {
                            self.restart_indexer();
                        }
                        // Indeks belum selesai: indexer latar TIDAK diulang dari
                        // byte 0 (file yang terus tumbuh tak akan pernah selesai);
                        // ekor yang bertambah diindeks saat hasil akhirnya tiba
                        // (lihat poll_channels: Done + index_tail).
                        self.doc.size = new_size;
                        self.doc.mtime = cur.mtime;
                        self.follow_fp = cur.head.clone();
                        if self.doc.stick_bottom {
                            let vis = self.last_visible.max(10);
                            self.top_row = self.total_view_rows().saturating_sub(vis);
                        }
                        // Hasil/filter aktif ikut memanjang: pindai ulang
                        // HANYA ekor (seek), gabung diam-diam. Dilewati bila
                        // indeks belum komplet (nomor baris tak pasti) atau
                        // pencarian/filter sedang berjalan.
                        if self.doc.index.complete && old_lines > 0 {
                            self.refresh_search_tail(old_bytes, old_lines);
                            if self.doc.filter_active {
                                self.refresh_filter_tail(old_bytes, old_lines);
                            }
                        }
                    }
                    Err(e) => self.doc.status = e,
                }
            }
            FollowEvent::TruncatedOrRotated => {
                // Hasil/filter Hits mengacu byte lama: batalkan worker-nya
                // DULU agar batch basi tak bergabung setelah buka ulang.
                self.doc.search_gen += 1;
                self.gen_shared.store(self.doc.search_gen, Ordering::Relaxed);
                self.search_cancel.store(true, Ordering::Relaxed);
                self.search_rx = None;
                self.filter_cancel.store(true, Ordering::Relaxed);
                self.filter_rx = None;
                self.search_merge_quiet = false;
                self.filter_append = false;
                self.pending_key = None;
                // Ekspor latar membaca file lama: hentikan juga.
                self.export_cancel.store(true, Ordering::Relaxed);
                self.export_rx = None;
                if let Err(e) = self.doc.reopen_after_rotate() {
                    self.doc.status = e;
                } else {
                    // Revisi file berubah -> cache pencarian gugur.
                    self.search_cache.clear();
                    // Isi baris berubah -> cache teks tampil ikut gugur.
                    self.disp_cache.clear();
                      // Hasil & filter lama tak valid lagi di file baru.
                      self.doc.hits.clear();
                      self.current_hit = None;
                      self.search_grand_total = 0;
                      self.merge_base = 0;
                      self.search_page_active = false;
                      self.page_base = 0;
                      // Snapshot tersimpan mengacu nomor baris lama: gugur juga.
                      self.kept.clear();
                      self.kept_view = None;
                      self.doc.search_in_progress = false;
                    self.doc.search_error = None;
                    self.doc.search_truncated = false;
                    self.doc.filter_map.clear();
                    self.doc.filter_active = false;
                    self.refresh_mode_map();
                    self.selected_line = 1;
                    // Sidik baru diadopsi; peta marker dibangun ulang.
                    self.follow_fp = load_identity(&self.doc.path)
                        .ok()
                        .and_then(|id| id.head);
                    self.marker_bits = None;
                    self.marker_size = 0;
                    self.time_hist = None;
                    // indeks ulang
                    self.restart_indexer();
                    self.top_row = 0;
                    // Beri tahu eksplisit: jangan lompat diam-diam.
                    self.doc.status = String::from(
                        "File dipotong/dirotasi: dibuka ulang dari awal; hasil & filter dikosongkan.",
                    );
                }
            }
        }
    }
}
