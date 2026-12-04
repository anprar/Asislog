// English comments: ViewMode + TabState (one tab: search/filter/follow/nav state) (split from app.rs; behavior unchanged).
#![allow(unused_imports)]
// English comments: AsisLog egui app (tabs, shortcuts, background jobs).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::engine::decode::Encoding;
use crate::engine::filter::{parse_filter, ParsedFilter};
use crate::engine::follow::{check_follow, load_identity, FollowEvent};
use crate::engine::index::{self, SparseIndex};
use crate::engine::search::{self, CacheKey, FileRev, Hit, SearchCache};
use crate::engine::{format_count, format_size, BlockKind, BookmarkColor, Doc};
use crate::store::{HighlightRule, HighlightSet, HistEntry, Preset};
use crate::ui::{
    dialogs::parse_goto,
    dialogs::GotoTarget,
    icons::{icon_button, Icon},
    results::result_row,
    theme::Tema,
    viewer::{self, CompiledRule},
};
use super::*;


/// Mode tampil viewport: semua baris, hanya hasil, atau hanya penanda.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    All,
    Hits,
    Marks,
}

impl ViewMode {
    pub fn nama(self) -> &'static str {
        self.nama_in(crate::i18n::Lang::Id)
    }

    pub fn nama_in(self, lang: crate::i18n::Lang) -> &'static str {
        lang.tr(match self {
            ViewMode::All => "Semua",
            ViewMode::Hits => "Hasil",
            ViewMode::Marks => "Penanda",
        })
    }

    pub fn semua() -> &'static [ViewMode] {
        &[ViewMode::All, ViewMode::Hits, ViewMode::Marks]
    }

    /// Parse nama Indonesia kembali (untuk sesi/workspace); tak dikenal = Semua.
    /// Accepts English too ("Results"/"Bookmarks") for forward compatibility.
    pub fn from_nama(s: &str) -> ViewMode {
        match s {
            "Hasil" | "Results" => ViewMode::Hits,
            "Penanda" | "Bookmarks" => ViewMode::Marks,
            _ => ViewMode::All,
        }
    }
}

/// Status pencarian per-tab (klogg parity: NoSearch / Static / Auto-refreshing
/// / Truncated + Searching + Error). Single source of truth untuk chip status
/// dan indikator redup; diturunkan dari flag worker yang sudah ada.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SearchState {
    /// Belum ada query (kolom cari kosong).
    #[default]
    NoSearch,
    /// Worker berjalan (pencarian manual penuh).
    Searching,
    /// Ekor follow menggabung diam-diam (LIVE + query aktif).
    AutoRefreshing,
    /// Selesai, hasil statis lengkap.
    Static,
    /// Selesai tapi dipangkas batas (200 rb default / Options).
    Truncated,
    /// Query/worker galat.
    Error,
}

impl SearchState {
    pub fn label_in(self, lang: crate::i18n::Lang) -> &'static str {
        lang.tr(match self {
            SearchState::NoSearch => "Siap",
            SearchState::Searching => "Mencari…",
            SearchState::AutoRefreshing => "Auto-refresh…",
            SearchState::Static => "Statis",
            SearchState::Truncated => "Dibatasi",
            SearchState::Error => "Galat",
        })
    }
}

// ---------- one tab ----------

/// One pinned result set ("keep results", klogg parity): a frozen copy of
/// a finished search to compare against while the live query moves on.
/// Session-only (never persisted): each holds at most MAX_STORED_HITS hits
/// (24 B each), and at most MAX_KEPT snapshots per tab exist.
#[derive(Clone, Debug)]
pub(crate) struct KeptResult {
    pub name: String,
    pub query: String,
    pub hits: Vec<Hit>,
}

/// Max pinned snapshots per tab (memory bound, documented in UI).
pub(crate) const MAX_KEPT: usize = 5;

pub(crate) struct TabState {
    pub(crate) doc: Doc,
    pub(crate) search_text: String,
    pub(crate) last_searched: String,
    pub(crate) debounce_at: Option<Instant>,
    pub(crate) case_sensitive: bool,
    pub(crate) regex_on: bool,
    /// True when the regex needs the fancy backtracking engine (look-around
    /// / backreferences): shown honestly in the mode label, and the worker
    /// takes the sequential fancy path instead of the rayon fast path.
    pub(crate) regex_complex: bool,
    pub(crate) current_hit: Option<usize>,
    /// Progress pindaian pencarian (diperbarui per batch).
    pub(crate) search_scanned: u64,
    /// When the running scan started (throughput / ETA in the search row).
    pub(crate) search_started: Option<std::time::Instant>,
    pub(crate) search_total: u64,
    /// Exact in-scope match total for the current query (see
    /// `SearchBatchMsg::grand_total`). Equals `hits.len()` unless
    /// truncated; tail-refresh merges add onto `merge_base`.
    pub(crate) search_grand_total: u64,
    /// Grand-total baseline preserved across a quiet tail merge.
    pub(crate) merge_base: u64,
    /// View row count seen last frame (follow pin source of truth).
    /// The bottom pin engages only while this GROWS (new rows arrived);
    /// manual scroll-up releases it without passive re-stick.
    pub(crate) follow_total: u64,
    /// True while a continuation page job is in flight: batches APPEND
    /// to existing hits, grand_total keeps the first-page exact value,
    /// and the cache key is re-armed (a page completing the set caches).
    pub(crate) search_page_active: bool,
    /// Stored-hit index where the current page started (jump target).
    pub(crate) page_base: usize,
    /// Cache hasil lengkap per query+revisi file (pola ulang = instan).
    pub(crate) search_cache: SearchCache,
    /// Kunci cache untuk pencarian yang sedang berjalan.
    pub(crate) pending_key: Option<CacheKey>,
    pub(crate) filter_text: String,
    pub(crate) top_row: u64,
    pub(crate) selected_line: u64,
    pub(crate) hover_line: Option<u64>,
    /// File temp hasil ekstrak arsip (dihapus saat tab ditutup).
    pub(crate) temp_path: Option<PathBuf>,
    /// Arsip asal bila tab diekstrak dari zip/tar/gz (untuk sesi/workspace;
    /// doc.path menunjuk temp yang akan dihapus).
    pub(crate) archive_src: Option<PathBuf>,
    /// Label kustom tab (None = nama file). P1-15 rename, ikut sesi.
    pub(crate) alias: Option<String>,
    /// Mode tampil viewport + peta barisnya.
    pub(crate) view_mode: ViewMode,
    pub(crate) mode_lines: Vec<u64>,
    /// Cakupan pencarian (baris lo..=hi) + teks dialog + buka dialog.
    pub(crate) scope: Option<(u64, u64)>,
    pub(crate) scope_a: String,
    pub(crate) scope_b: String,
    pub(crate) scope_open: bool,
    pub(crate) scope_msg: String,
    pub(crate) show_bookmarks: bool,
    /// Saringan ketik di panel penanda.
    pub(crate) mark_query: String,
    /// Rentang waktu yang sedang diterapkan sebagai filter (start, end).
    pub(crate) range_applied: Option<(String, String)>,
    /// Panel hasil diciutkan (header saja) agar viewport log lega.
    pub(crate) results_collapsed: bool,
    /// Pinned result snapshots (keep results) + which one is shown.
    /// `kept_view=None` = live results; `Some(i)` = frozen snapshot i.
    pub(crate) kept: Vec<KeptResult>,
    pub(crate) kept_view: Option<usize>,
    pub(crate) goto_open: bool,
    pub(crate) goto_input: String,
    pub(crate) goto_msg: String,
    pub(crate) export_open: bool,
    pub(crate) export_context: usize,
    pub(crate) index_rx: Option<mpsc::Receiver<IndexUpdate>>,
    pub(crate) search_rx: Option<mpsc::Receiver<SearchBatchMsg>>,
    pub(crate) filter_rx: Option<mpsc::Receiver<crate::engine::LineSet>>,
    /// Cancel flag for the in-flight filter worker (a superseding filter
    /// or clear stops it promptly instead of wasting a full scan).
    pub(crate) filter_cancel: Arc<AtomicBool>,
    /// Peta bucket ERROR/WARN (512 byte) + ukuran file saat dipindai.
    pub(crate) marker_bits: Option<crate::app::MarkerMap>,
    pub(crate) marker_size: u64,
    pub(crate) marker_rx: Option<mpsc::Receiver<MarkerUpdate>>,
    /// Cancel flag untuk marker scan latar (tab ditutup/rotasi).
    pub(crate) marker_cancel: Arc<AtomicBool>,
    /// Histogram ERROR per menit (shading strip).
    pub(crate) time_hist: Option<TimeHist>,
    /// Catatan follow segar, mis. `+128 baris baru` (+ waktu).
    pub(crate) follow_note: Option<(String, Instant)>,
    /// Interval poll follow (ms) — dari Options (P1-13).
    pub(crate) follow_ms: u64,
    /// Jumlah baris terlihat terakhir (untuk posisi lompat 40% viewport).
    pub(crate) last_visible: u64,
    /// History navigasi (nomor baris) + posisi kini. Maks 200.
    pub(crate) hist: Vec<u64>,
    pub(crate) hist_pos: usize,
    /// True bila penanda berubah dan sidecar perlu ditulis ulang.
    pub(crate) marks_dirty: bool,
    /// top_row terakhir yang tercatat untuk sesi (hemat tulis).
    pub(crate) saved_top: u64,
    pub(crate) gen_shared: Arc<AtomicU64>,
    pub(crate) index_cancel: Arc<AtomicBool>,
    pub(crate) search_cancel: Arc<AtomicBool>,
    pub(crate) last_follow_poll: Instant,
    /// Last shrink-guard metadata check (all tabs, follow or not).
    pub(crate) last_shrink_check: Instant,
    /// Inline search-match matchers, keyed by (query, regex, case).
    pub(crate) match_hl: Option<((String, bool, bool), Vec<CompiledRule>)>,
    /// QuickFind inline highlight matcher (keyed by its text).
    pub(crate) qf_hl: Option<(String, CompiledRule)>,
    /// Background timestamp jump / time-range job.
    pub(crate) jump_job: Option<JumpJob>,
    /// Split pane: main-view line it was last scrolled to (sync trigger).
    pub(crate) split_synced_line: u64,
    /// Wrap mode: rows fully visible last frame (paging step).
    pub(crate) wrap_fit: u64,
    /// Columnizer view (detected log format) + cached detection result.
    pub(crate) col_view: bool,
    pub(crate) fmt_cache: Option<Option<usize>>,
    /// Active text drag: origin (line, char column).
    pub(crate) drag_origin: Option<(u64, u32)>,
    /// Multi-line drag: char columns at (sel_anchor, sel_active). With a
    /// line range this makes the first/last line partial (editor-style).
    pub(crate) sel_cols: Option<(u32, u32)>,
    /// Sidik head terakhir untuk follow (None = belum diketahui).
    pub(crate) follow_fp: Option<String>,
    /// Cache teks tampil per baris (ringkasan JSON dkk): line -> String.
    /// Isi baris lama tak berubah saat append, jadi cache hanya gugur saat
    /// rotasi/reopen atau ganti encoding (lihat bawah).
    pub(crate) disp_cache: HashMap<u64, String>,
    /// True saat batch search yang masuk adalah gabungan ekor follow
    /// (tanpa lompat ke hasil pertama / buka panel / tulis cache).
    pub(crate) search_merge_quiet: bool,
    /// True saat hasil filter yang masuk adalah tambahan ekor (extend,
    /// bukan ganti; top_row dipertahankan).
    pub(crate) filter_append: bool,
    /// Hasil ekspor latar yang masuk (progres + selesai).
    pub(crate) export_rx: Option<mpsc::Receiver<ExportMsg>>,
    /// Batalkan ekspor latar yang berjalan (tombol Batal / rotasi).
    pub(crate) export_cancel: Arc<AtomicBool>,
    // ---- P0-1: word wrap ----
    /// Toggle word-wrap viewport (per-tab, ikut sesi).
    pub(crate) word_wrap: bool,
    /// Cache wrap: baris -> jumlah baris visual (None = hitung ulang).
    /// Gugur saat file berubah (rotasi/append) atau ganti encoding.
    pub(crate) wrap_rows_cache: HashMap<u64, u32>,
    // ---- scroll mendatar kustom (tanpa ScrollArea: tak mengganggu seleksi) ----
    /// Offset geser mendatar (px) saat Lipat mati. Dipakai untuk menggeser
    /// konten daftar log lewat lajur geser buatan sendiri.
    pub(crate) h_scroll: f32,
    /// Lebar konten log terukur frame lalu (px) untuk underpinning lajur geser.
    pub(crate) h_content_w: f32,
    /// Horizontal lane latched on once any line overflowed in this tab.
    /// Showing/hiding it per frame changed the list height by 14 px as long
    /// lines scrolled in and out: visible rows flipped 28<->29, the thumb
    /// resized mid-drag (stutter), and a long line at the bottom edge could
    /// toggle it every frame.
    pub(crate) hbar_latched: bool,
    // ---- P0-2: text selection ----
    /// Seleksi baris (anchor, aktif) — 1-based; None = tanpa seleksi.
    pub(crate) sel_anchor: Option<u64>,
    pub(crate) sel_active: Option<u64>,
    /// Seleksi sebagian baris (line, col_start, col_end) — portion select.
    pub(crate) sel_portion: Option<(u64, u32, u32)>,
    /// Deteksi klik ganda manual (baris + waktu). egui hanya melihat
    /// klik ganda bila dua klik arrive di frame BERBEDA dalam timeout-nya;
    /// pada file raksasa frame lambat sehingga kedua klik coalesce dan
    /// klik ganda hilang.-detector ini bebas frame-rate.
    pub(crate) dbl_click_at: Option<Instant>,
    pub(crate) dbl_click_line: u64,
    /// Rentang tambahan non-kontigu (Ctrl+klik): daftar (lo, hi) 1-based,
    /// selalu ternormalisasi (terurut, tak tumpang-tindih). Bersama seleksi
    /// primer (anchor/active) membentuk himpunan multi-seleksi klogg-parity.
    pub(crate) sel_extra: Vec<(u64, u64)>,
    // ---- P0-5: QuickFind ----
    /// QuickFind bar: teks, arah (true = maju), posisi hasil kini.
    pub(crate) qf_text: String,
    pub(crate) qf_open: bool,
    pub(crate) qf_forward: bool,
    pub(crate) qf_match: Option<(u64, u32, u32)>,
    pub(crate) qf_msg: Option<(String, Instant)>,
    /// State interaksi baris saran riwayat pencarian (agar tidak hilang saat tombol diklik).
    pub(crate) sug_active: bool,
    /// Session-only: last non-Plain resolved auto language (status display).
    pub(crate) lang_auto_label: Option<&'static str>,
}

/// What a finished [`JumpJob`] does with its byte range.
pub(crate) enum JumpKind {
    /// Goto timestamp: navigate (and close the goto dialog).
    Goto,
    /// Time window filter `[t0, t1]` with a human label.
    Range { label: String },
}

/// Background timestamp search over the file bytes (bisection on
/// monotonic logs, parallel linear scan otherwise).
pub(crate) struct JumpJob {
    pub rx: mpsc::Receiver<Option<(usize, usize)>>,
    pub kind: JumpKind,
    pub cancel: Arc<AtomicBool>,
}

impl TabState {
    pub(crate) fn new(doc: Doc) -> Self {
        let gen_shared = Arc::new(AtomicU64::new(0));
        let index_cancel = Arc::new(AtomicBool::new(false));
        let (index_tx, index_rx) = mpsc::channel();
        // Sidecar hit / small file: index already complete, skip the rescan.
        let index_rx = if doc.index.complete {
            None
        } else {
            spawn_indexer(
                doc.path.clone(),
                doc.encoding(),
                doc.bom_len,
                doc.size,
                index_tx,
                index_cancel.clone(),
            );
            Some(index_rx)
        };
        Self {
            doc,
            search_text: String::new(),
            last_searched: String::new(),
            debounce_at: None,
            case_sensitive: false,
            regex_on: false,
            regex_complex: false,
            current_hit: None,
            search_scanned: 0,
            search_started: None,
            search_total: 0,
            search_grand_total: 0,
            merge_base: 0,
            follow_total: 0,
            search_page_active: false,
            page_base: 0,
            search_cache: SearchCache::new(search::effective_cache_entries()),
            pending_key: None,
            filter_text: String::new(),
            top_row: 0,
            selected_line: 1,
            hover_line: None,
            temp_path: None,
            archive_src: None,
            alias: None,
            view_mode: ViewMode::All,
            mode_lines: Vec::new(),
            scope: None,
            scope_a: String::new(),
            scope_b: String::new(),
            scope_open: false,
            scope_msg: String::new(),
            show_bookmarks: false,
            mark_query: String::new(),
            range_applied: None,
            results_collapsed: true,
            kept: Vec::new(),
            kept_view: None,
            goto_open: false,
            goto_input: String::new(),
            goto_msg: String::new(),
            export_open: false,
            export_context: 10,
            index_rx,
            search_rx: None,
            filter_rx: None,
            filter_cancel: Arc::new(AtomicBool::new(false)),
            marker_bits: None,
            marker_size: 0,
            marker_rx: None,
            marker_cancel: Arc::new(AtomicBool::new(false)),
            time_hist: None,
            follow_note: None,
            follow_ms: crate::engine::follow::FOLLOW_POLL_MS,
            last_visible: 30,
            hist: Vec::new(),
            hist_pos: 0,
            marks_dirty: false,
            saved_top: 0,
            gen_shared,
            index_cancel,
            search_cancel: Arc::new(AtomicBool::new(false)),
            last_follow_poll: Instant::now(),
            last_shrink_check: Instant::now(),
            match_hl: None,
            qf_hl: None,
            jump_job: None,
            split_synced_line: 0,
            wrap_fit: 0,
            drag_origin: None,
            sel_cols: None,
            col_view: false,
            fmt_cache: None,
            follow_fp: None,
            disp_cache: HashMap::new(),
            search_merge_quiet: false,
            filter_append: false,
            export_rx: None,
            export_cancel: Arc::new(AtomicBool::new(false)),
            word_wrap: false,
            wrap_rows_cache: HashMap::new(),
            h_scroll: 0.0,
            h_content_w: 0.0,
            hbar_latched: false,
            sel_anchor: None,
            sel_active: None,
            sel_portion: None,
            dbl_click_at: None,
            dbl_click_line: 0,
            sel_extra: Vec::new(),
            qf_text: String::new(),
            qf_open: false,
            qf_forward: true,
            qf_match: None,
            qf_msg: None,
            sug_active: false,
            lang_auto_label: None,
        }
    }

    /// Byte spans of the active search inside a displayed line (inline
    /// match highlight). Matchers compile once per query; boolean queries
    /// highlight their positive terms. Fancy-only regexes yield no spans.
    pub(crate) fn match_spans(&mut self, disp: &str) -> Vec<(usize, usize)> {
        let mut out = self.search_match_spans(disp);
        // QuickFind text is highlighted too while its bar is open.
        if self.qf_open && !self.qf_text.trim().is_empty() && !disp.is_empty() {
            let qf = self.qf_text.clone();
            if self.qf_hl.as_ref().map(|(k, _)| k != &qf).unwrap_or(true) {
                self.qf_hl = CompiledRule::compile(&qf, false, false, "yellow", false, false, false).map(|r| (qf, r));
            }
            if let Some((_, r)) = &self.qf_hl {
                out.extend(r.find_spans(disp).into_iter().take(256));
                out.sort_unstable();
            }
        }
        out
    }

    fn search_match_spans(&mut self, disp: &str) -> Vec<(usize, usize)> {
        let q = self.last_searched.trim().to_string();
        if q.is_empty() || disp.is_empty() || (self.doc.hits.is_empty() && !self.doc.search_in_progress) {
            return Vec::new();
        }
        let key = (q.clone(), self.regex_on, self.case_sensitive);
        if self.match_hl.as_ref().map(|(k, _)| k != &key).unwrap_or(true) {
            let mut rules = Vec::new();
            let cs = self.case_sensitive;
            if !self.regex_on && crate::engine::query::is_boolean_query(&q) {
                if let Ok(parsed) = crate::engine::query::parse_query(&q) {
                    for t in parsed.positive_terms() {
                        if let Some(r) = CompiledRule::compile(t, false, cs, "yellow", false, false, false) {
                            rules.push(r);
                        }
                    }
                }
            } else { if let Some(r) = CompiledRule::compile(&q, self.regex_on, cs, "yellow", false, false, false) {
                rules.push(r);
            }}
            self.match_hl = Some((key, rules));
        }
        let mut out: Vec<(usize, usize)> = Vec::new();
        if let Some((_, rules)) = &self.match_hl {
            for r in rules {
                out.extend(r.find_spans(disp).into_iter().take(256));
            }
        }
        out.sort_unstable();
        out
    }

    /// Teks tampil untuk satu baris (ringkasan JSON dkk), di-cache per nomor
    /// baris agar frame ulang tak mengulang parse. Penelepon memberi teks
    /// terdecode; kunci nomor-baris aman karena isi lama tak berubah
    /// (rotasi mengosongkan cache, encoding mengosongkan cache).
    pub(crate) fn display_cached(&mut self, line: u64, text: &str) -> String {
        if let Some(s) = self.disp_cache.get(&line) {
            return s.clone();
        }
        let disp = crate::engine::jsonlog::display_text(text);
        // Batas longgar tanpa LRU: viewport hanya menyentuh ~ribuan baris.
        if self.disp_cache.len() > 8192 {
            self.disp_cache.clear();
        }
        self.disp_cache.insert(line, disp.clone());
        disp
    }

    /// P0-1: jumlah baris VISUAL untuk satu baris log pada lebar kolom
    /// (`chars_w` = kapasitas karakter). Wrap word-aware: pemenggalan di
    /// spasi bila bisa, fallback hard-break untuk token raksasa.
    /// Hasin di-cache per (baris); cache gugur saat file berubah.
    #[allow(dead_code)] // wrap paging now uses measured rows (wrap_fit)
    pub(crate) fn wrap_count(&mut self, line: u64, text: &str, chars_w: u32) -> u32 {
        if chars_w < 8 {
            return 1;
        }
        let key = line;
        if let Some(n) = self.wrap_rows_cache.get(&key) {
            // Lebar berubah (resize) menggugurkan cache — cek kasar cukup:
            // jumlah baris tergantung lebar, jadi cache hanya valid bila
            // pemanggil membersihkannya saat resize. Simpan lebar tidak
            // dilakukan agar sederhana; cache dibersihkan saat resize.
            return *n;
        }
        let w = chars_w as usize;
        let mut rows = 0u32;
        let mut cur = 0usize;
        let mut last_space: Option<usize> = None;
        let mut in_space = false;
        let iter = text.char_indices().peekable();
        for (bi, ch) in iter {
            let width = if ch == '\t' { 4 } else { 1 };
            if cur + width > w {
                // Wrap: di spasi bila ada, else hard-break.
                let break_at = match last_space {
                    Some(s) if s > 0 => s + 1,
                    _ => bi,
                };
                let _ = break_at;
                rows += 1;
                cur = 0;
                // Mulai segmen baru dari karakter ini; spasi di depan
                // segmen baru dilewati.
                if ch.is_whitespace() {
                    continue;
                }
                last_space = None;
            }
            cur += width;
            if ch == ' ' {
                if !in_space {
                    last_space = Some(bi);
                    in_space = true;
                }
            } else {
                in_space = false;
            }
        }
        rows += 1; // segmen terakhir
        let n = rows.max(1);
        if self.wrap_rows_cache.len() > 8192 {
            self.wrap_rows_cache.clear();
        }
        self.wrap_rows_cache.insert(key, n);
        n
    }

    pub(crate) fn total_view_rows(&self) -> u64 {
        if self.view_mode != ViewMode::All {
            self.mode_lines.len().max(1) as u64
        } else {
            self.doc.view_row_count().max(1)
        }
    }

    /// View-row -> nomor baris asli (hormati mode tampil dulu, lalu filter).
    pub(crate) fn row_to_line(&self, row: u64) -> Option<u64> {
        if self.view_mode != ViewMode::All {
            self.mode_lines.get(row as usize).copied()
        } else {
            self.doc.view_row_to_line(row)
        }
    }

    /// Bangun ulang peta mode tampil dari hits/penanda kini.
    pub(crate) fn refresh_mode_map(&mut self) {
        self.mode_lines = match self.view_mode {
            ViewMode::All => Vec::new(),
            ViewMode::Hits => self.doc.hits.iter().map(|h| h.line).collect(),
            ViewMode::Marks => self.doc.bookmarks.iter().map(|b| b.line).collect(),
        };
        if self.view_mode != ViewMode::All {
            self.top_row = 0;
        }
    }

    /// Nama tampil tab: alias kustom bila ada, else nama file. P1-15.
    pub(crate) fn display_name(&self) -> &str {
        self.alias
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.doc.file_name)
    }

    /// Status pencarian kini (P1-12 state machine). Prioritas: worker dulu,
    /// lalu galat, lalu pangkas, lalu kosong, lalu statis.
    pub(crate) fn search_state(&self) -> SearchState {        if self.doc.search_in_progress {
            if self.search_merge_quiet {
                return SearchState::AutoRefreshing;
            }
            return SearchState::Searching;
        }
        if self.doc.search_error.is_some() {
            return SearchState::Error;
        }
        if self.doc.search_truncated {
            return SearchState::Truncated;
        }
        if self.search_text.trim().is_empty() {
            return SearchState::NoSearch;
        }
        SearchState::Static
    }

    /// Revisi file untuk kunci cache (ukuran + mtime).
    pub(crate) fn file_rev(&self) -> FileRev {
        let (s, n) = match self.doc.mtime {
            Some(t) => match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => (d.as_secs(), d.subsec_nanos()),
                Err(_) => (0, 0),
            },
            None => (0, 0),
        };
        FileRev { size: self.doc.size, mtime_s: s, mtime_n: n }
    }

}

mod follow;
mod quickfind;
mod jobs;
mod selection;
#[cfg(test)]
mod tests;
