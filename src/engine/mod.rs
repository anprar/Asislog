// English comments: Doc owns one tab's mmap + index + search/filter state.
// UI paints only visible lines; engine never clones the whole file.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

pub mod archive;
pub mod decode;
pub mod fancypre;
pub mod filter;
pub mod formats;
pub mod follow;
pub mod index;
pub mod jsonlog;
pub mod langdet;
pub mod lineset;
pub mod marks;
pub mod merge;
pub mod mmap;
pub mod paged;
pub mod timejump;
pub mod timeline;
pub mod parser;
pub mod query;
pub mod scratch;
pub mod search;
pub mod squery;
pub mod sqlcols;
pub mod top_n;
pub mod watch;
pub mod wideline;

pub use decode::Encoding;
pub use filter::ParsedFilter;
pub use langdet::LangSel;
pub use index::SparseIndex;
pub use lineset::LineSet;
pub use search::Hit;
pub use sqlcols::{parse_sql_cols, SqlCols};
pub use top_n::{top_errors, top_sessions, TopItem};
pub use wideline::WideLineReader;

/// Max bytes allowed through the clipboard. Was 16 MB, which users hit
/// with ordinary blocks; Windows' clipboard holds this fine (the copy is
/// one contiguous read + decode, not per line). Bigger blocks: "Simpan
/// seleksi ke file…" (Ctrl+S) streams without a cap.
pub const COPY_CAP_BYTES: usize = 256 * 1024 * 1024;

/// Status text when a selection is over the clipboard cap (with size).
pub fn copy_cap_msg(bytes: u64) -> String {
    format!(
        "Pilihan {} melebihi batas salin {}. Gunakan “Simpan seleksi ke file…” (Ctrl+S).",
        format_size(bytes),
        format_size(COPY_CAP_BYTES as u64)
    )
}
/// Decoded-line LRU capacity.
pub const CACHE_CAP: usize = 2000;
/// Display decode budget per line (viewport/results/labels). Giant
/// single-line blobs (100 MB minified INSERT) decode only this much;
/// copy/export still read the full line.
/// LRU entries above this size are skipped (see DecodedCache::put).
pub const HEAD_BYTES: usize = 16 * 1024;
/// Raw lines above this size never enter the LRU (would evict everything
/// useful and hoard heap); they re-decode on demand.
pub const CACHE_ENTRY_MAX: usize = 256 * 1024;
/// Max bytes of decoded text fed to language detection (auto mode).
pub const LANG_DETECT_SAMPLE: usize = 256 * 1024;

fn langdet_sample_bytes() -> usize {
    LANG_DETECT_SAMPLE * 2 // worst-case UTF-16 growth + slack
}

/// One viewport row.
#[derive(Clone, Debug)]
pub struct LineView {
    /// 1-based original line number (gutter).
    pub line_no: u64,
    pub byte_offset: u64,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Bookmark {
    pub line: u64,
    pub byte: u64,
    pub label: String,
    pub color: BookmarkColor,
}

/// Warna penanda (disimpan di sidecar; dipetakan ke Color32 di UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BookmarkColor {
    #[default]
    Default,
    Blue,
    Green,
    Yellow,
    Red,
    Purple,
}

impl BookmarkColor {
    pub fn semua() -> &'static [BookmarkColor] {
        &[
            BookmarkColor::Default,
            BookmarkColor::Blue,
            BookmarkColor::Green,
            BookmarkColor::Yellow,
            BookmarkColor::Red,
            BookmarkColor::Purple,
        ]
    }

    pub fn nama(self) -> &'static str {
        self.nama_in(crate::i18n::Lang::Id)
    }

    pub fn nama_in(self, lang: crate::i18n::Lang) -> &'static str {
        lang.tr(match self {
            BookmarkColor::Default => "Bawaan",
            BookmarkColor::Blue => "Biru",
            BookmarkColor::Green => "Hijau",
            BookmarkColor::Yellow => "Kuning",
            BookmarkColor::Red => "Merah",
            BookmarkColor::Purple => "Ungu",
        })
    }

    pub fn key(self) -> &'static str {
        match self {
            BookmarkColor::Default => "default",
            BookmarkColor::Blue => "blue",
            BookmarkColor::Green => "green",
            BookmarkColor::Yellow => "yellow",
            BookmarkColor::Red => "red",
            BookmarkColor::Purple => "purple",
        }
    }

    pub fn from_key(s: &str) -> BookmarkColor {
        match s {
            "blue" => BookmarkColor::Blue,
            "green" => BookmarkColor::Green,
            "yellow" => BookmarkColor::Yellow,
            "red" => BookmarkColor::Red,
            "purple" => BookmarkColor::Purple,
            _ => BookmarkColor::Default,
        }
    }
}

/// Simple LRU for decoded lines: line_no -> text.
struct DecodedCache {
    cap: usize,
    map: HashMap<u64, String>,
    order: VecDeque<u64>,
}

impl DecodedCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }
    fn get(&mut self, line: u64) -> Option<String> {
        self.map.get(&line).cloned()
    }
    fn put(&mut self, line: u64, text: String) {
        if self.map.contains_key(&line) {
            return;
        }
        // Giant lines bypass the cache (a 100 MB entry would evict everything
        // useful and hoard heap); they re-decode on demand, display paths use
        // bounded get_line_head anyway.
        if text.len() > CACHE_ENTRY_MAX {
            return;
        }
        if self.map.len() >= self.cap
            && let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        self.order.push_back(line);
        self.map.insert(line, text);
    }
    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// Byte source of a Doc.
enum Backing {
    Empty,
    /// Long-lived read-only mapping (default; fastest random access).
    Mapped(Arc<memmap2::Mmap>),
    /// Follow mode: positional reads + page cache, no long-lived mapping.
    Paged(Arc<paged::PagedFile>),
}

/// One open file (one tab). Read-only.
pub struct Doc {
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    /// Auto-detected encoding + BOM length.
    pub detected: Encoding,
    pub bom_len: usize,
    /// True when the head sample is NUL-dense (database blob, not text).
    /// Line counts and line search are meaningless for such files; the UI
    /// warns and points at Hex Peek instead of silently showing garbage.
    pub is_binary: bool,
    /// User override (None = automatic).
    pub encoding_override: Option<Encoding>,
    /// Syntax mode per tab (Auto / Off / fixed language). Auto resolves via
    /// `langdet::detect` over a decoded head sample; resolved value + the
    /// (size, encoding) it was computed from are cached here.
    pub lang_sel: crate::engine::langdet::LangSel,
    pub lang_resolved: crate::engine::langdet::SourceLang,
    pub lang_cache_key: (u64, crate::engine::decode::Encoding),
    pub index: SparseIndex,
    pub search_gen: u64,
    pub hits: Vec<Hit>,
    pub search_truncated: bool,
    pub search_error: Option<String>,
    pub search_in_progress: bool,
    pub filter: ParsedFilter,
    /// Filtered view rows -> original lines, roaring-compressed
    /// (a 200M-line match costs MBs, not 1.6 GB).
    pub filter_map: LineSet,
    pub filter_active: bool,
    pub follow: bool,
    pub stick_bottom: bool,
    pub bookmarks: Vec<Bookmark>,
    /// Last Indonesian status/warning for this doc.
    pub status: String,
    backing: Backing,
    cache: DecodedCache,
    /// Memo: line start byte -> end byte, for lines longer than the
    /// display head (full length scanned once, not every frame).
    long_ends: std::sync::Mutex<std::collections::HashMap<u64, u64>>,
}

/// Jenis blok dump untuk salin/ekspor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Transaction,
    Checkpoint,
}

impl Doc {
    /// Open read-only, mmap, detect encoding, try sidecar. Never panics on I/O.
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let md = std::fs::metadata(&path)
            .map_err(|e| format!("Gagal membuka file '{}': {}", path.display(), e))?;
        if !md.is_file() {
            return Err(format!("Bukan file: '{}'", path.display()));
        }
        let size = md.len();
        let mtime = md.modified().ok();
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        // Empty file: no mmap needed.
        if size == 0 {
            return Ok(Self {
                path,
                file_name,
                size,
                mtime,
                detected: Encoding::Utf8,
                bom_len: 0,
                encoding_override: None,
                lang_sel: crate::engine::langdet::LangSel::Auto,
                lang_resolved: crate::engine::langdet::SourceLang::Plain,
                lang_cache_key: (0, Encoding::Utf8),
                is_binary: false,
                index: SparseIndex {
                    checkpoints: Vec::new(),
                    total_lines: 0,
                    total_bytes: 0,
                    complete: true,
                    progress: 1.0,
                },
                search_gen: 0,
                hits: Vec::new(),
                search_truncated: false,
                search_error: None,
                search_in_progress: false,
                filter: ParsedFilter::default(),
                filter_map: LineSet::new(),
                filter_active: false,
                follow: false,
                stick_bottom: false,
                bookmarks: Vec::new(),
                status: String::from("File kosong."),
                backing: Backing::Empty,
                cache: DecodedCache::new(CACHE_CAP),
                long_ends: Default::default(),
            });
        }

        let m = mmap::open_mmap(&path)
            .map_err(|e| format!("Gagal memetakan file '{}': {}", path.display(), e))?;
        let (detected, bom_len) = {
            let head_len = (m.len()).min(64 * 1024);
            decode::detect_encoding(&m[..head_len])
        };
        // Binary guard BEFORE indexing: NUL-dense heads (Firebird blobs,
        // executables) get an honest warning instead of fake line counts.
        let is_binary = {
            let head_len = (m.len()).min(8 * 1024);
            decode::is_binary_sample(&m[..head_len])
        };
        let nul_head = if is_binary {
            let head_len = (m.len()).min(8 * 1024);
            decode::count_nul_head(&m[..head_len])
        } else {
            0
        };
        let mut doc = Self {
            path,
            file_name,
            size,
            mtime,
            detected,
            bom_len,
            encoding_override: None,
            lang_sel: crate::engine::langdet::LangSel::Auto,
            lang_resolved: crate::engine::langdet::SourceLang::Plain,
            lang_cache_key: (0, Encoding::Utf8),
            is_binary,
            index: SparseIndex::empty(),
            search_gen: 0,
            hits: Vec::new(),
            search_truncated: false,
            search_error: None,
            search_in_progress: false,
            filter: ParsedFilter::default(),
            filter_map: LineSet::new(),
            filter_active: false,
            follow: false,
            stick_bottom: false,
            bookmarks: Vec::new(),
            status: String::from("Membuka… mengindeks latar."),
            backing: Backing::Mapped(Arc::new(m)),
            cache: DecodedCache::new(CACHE_CAP),
            long_ends: Default::default(),
        };
        // Show first screen instantly: build a tiny provisional index from head
        // so line 1..N resolve before background indexer finishes.
        doc.build_provisional_index();
        // Try sidecar for instant full index.
        doc.try_load_sidecar();
        if is_binary {
            doc.status = format!(
                "File biner terdeteksi ({} NUL di 8 KB pertama). Hitungan baris tak valid — gunakan Hex Peek.",
                crate::engine::format_count(nul_head as u64)
            );
        }
        Ok(doc)
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding_override.unwrap_or(self.detected)
    }

    pub fn set_encoding_override(&mut self, enc: Option<Encoding>) {
        self.encoding_override = enc;
        self.cache.clear();
        // Rebuild index synchronously for the new encoding mode (cheap head scan
        // for provisional; background thread completes the rest).
        self.build_provisional_index();
        self.try_load_sidecar();
        // Encoding change invalidates the decoded language sample.
        self.lang_cache_key = (0, Encoding::Utf8);
        if self.lang_sel == crate::engine::langdet::LangSel::Auto {
            self.lang_resolved = crate::engine::langdet::SourceLang::Plain;
        }
    }

    /// Effective language for coloring: manual pick, or auto-detection over a
    /// decoded head sample cached per (size, encoding). Never scans the whole
    /// file — detection cost is bounded by `LANG_DETECT_SAMPLE` once per tab.
    pub fn effective_lang(&mut self) -> crate::engine::langdet::SourceLang {
        let sel = self.lang_sel;
        if let crate::engine::langdet::LangSel::Fixed(l) = sel {
            return l;
        }
        if let crate::engine::langdet::LangSel::Off = sel {
            return crate::engine::langdet::SourceLang::Plain;
        }
        let key = (self.size, self.encoding());
        if self.lang_cache_key == key && self.lang_resolved != crate::engine::langdet::SourceLang::Plain
        {
            return self.lang_resolved;
        }
        let detected = self.detect_lang_now();
        self.lang_cache_key = key;
        self.lang_resolved = detected;
        detected
    }

    /// One-shot detection over the mmap head (no cache write; caller decides).
    fn detect_lang_now(&self) -> crate::engine::langdet::SourceLang {
        use crate::engine::langdet;
        if self.byte_len() == 0 {
            return langdet::SourceLang::Plain;
        }
        let head = self.read_range(0, langdet_sample_bytes() as u64);
        let raw: &[u8] = &head;
        let enc = self.encoding();
        // UTF-16 sample: drop the BOM then even-align before wide decoding.
        let text = if enc.is_wide() {
            let le = enc == Encoding::Utf16Le;
            let bom_le = raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE && le;
            let bom_be = raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF && !le;
            let start = if bom_le || bom_be { 2 } else { 0 };
            let body = &raw[start..];
            let aligned = &body[..body.len() - (body.len() % 2)];
            crate::engine::decode::decode_bytes(aligned, enc)
        } else {
            crate::engine::decode::decode_bytes(raw, enc)
        };
        langdet::detect(&text)
    }

    /// Mapping for background jobs (keeps the bytes alive even if the tab
    /// remaps). In follow (paged) mode a fresh TRANSIENT mapping is made for
    /// the job's lifetime only.
    pub fn mmap_arc(&self) -> Option<Arc<memmap2::Mmap>> {
        match &self.backing {
            Backing::Mapped(m) => Some(m.clone()),
            Backing::Paged(p) if !p.is_empty() => mmap::open_mmap(&self.path).ok().map(Arc::new),
            _ => None,
        }
    }

    /// Whole-file bytes — ONLY for the long-lived mapping. Paged (follow)
    /// docs return an empty slice: use [`Doc::with_data`] / [`Doc::read_range`].
    pub fn data(&self) -> &[u8] {
        match &self.backing {
            Backing::Mapped(m) => m.as_ref(),
            _ => &[],
        }
    }

    /// Current byte length of the backing (mapping or paged file).
    pub fn byte_len(&self) -> u64 {
        match &self.backing {
            Backing::Mapped(m) => m.len() as u64,
            Backing::Paged(p) => p.len(),
            Backing::Empty => 0,
        }
    }

    /// Bytes [start, end) (clamped). Borrowed from the mapping, or read
    /// through the page cache in follow mode.
    pub fn read_range(&self, start: u64, end: u64) -> std::borrow::Cow<'_, [u8]> {
        match &self.backing {
            Backing::Mapped(m) => {
                let e = (end as usize).min(m.len());
                let s = (start as usize).min(e);
                std::borrow::Cow::Borrowed(&m[s..e])
            }
            Backing::Paged(p) => std::borrow::Cow::Owned(p.read_range(start, end)),
            Backing::Empty => std::borrow::Cow::Borrowed(&[]),
        }
    }

    /// Run `f` over the whole file. Paged docs map TRANSIENTLY for the call
    /// only (bulk ops: QuickFind, tail index, snap) — the writer is blocked
    /// from truncating for milliseconds, not for the tab's lifetime.
    pub fn with_data<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        match &self.backing {
            Backing::Mapped(m) => f(m),
            Backing::Paged(p) if !p.is_empty() => match mmap::open_mmap(&self.path) {
                Ok(m) => f(&m),
                Err(_) => f(&[]),
            },
            _ => f(&[]),
        }
    }

    /// Mapping for an internal bulk scan: the long-lived one, or a
    /// transient one in paged mode (dropped by the caller right after).
    fn bulk_map(&self) -> Option<Arc<memmap2::Mmap>> {
        match &self.backing {
            Backing::Mapped(m) => Some(m.clone()),
            Backing::Paged(_) => mmap::open_mmap(&self.path).ok().map(Arc::new),
            Backing::Empty => None,
        }
    }

    /// True while the doc reads through the paged backing (follow mode).
    pub fn is_paged(&self) -> bool {
        matches!(self.backing, Backing::Paged(_))
    }

    /// Follow on => paged backing (no long-lived mapping: writers can
    /// truncate/copytruncate on Windows, no SIGBUS on shrink). Follow off
    /// => back to the fast mapping. No-op when already in the right mode.
    pub fn sync_backing(&mut self) {
        let want_paged = self.follow;
        match (&self.backing, want_paged) {
            (Backing::Mapped(_), true) => {
                if let Ok(p) = paged::PagedFile::open(&self.path) {
                    self.backing = Backing::Paged(Arc::new(p));
                    self.long_ends.lock().unwrap_or_else(|p| p.into_inner()).clear();
                }
            }
            (Backing::Paged(_), false) => {
                if let Ok(m) = mmap::open_mmap(&self.path) {
                    self.backing = Backing::Mapped(Arc::new(m));
                    self.long_ends.lock().unwrap_or_else(|p| p.into_inner()).clear();
                }
            }
            _ => {}
        }
    }

    /// Paged: start of the line `n` newlines after a known line start
    /// `from_byte`, reading growing windows (checkpoint gaps are <= 64 KiB,
    /// so one read nearly always suffices). None past EOF.
    fn paged_nth_line_start(&self, p: &paged::PagedFile, from_byte: u64, n: u64) -> Option<u64> {
        let enc = self.encoding();
        let le = enc == Encoding::Utf16Le;
        let mut win: u64 = 256 * 1024;
        loop {
            let end = (from_byte + win).min(p.len());
            let buf = p.read_range(from_byte, end);
            let mut seen = 0u64;
            let mut hit: Option<usize> = None;
            if enc.is_wide() {
                let mut i = 0usize;
                while i + 1 < buf.len() {
                    let nl = if le { buf[i] == 0x0A && buf[i + 1] == 0 } else { buf[i] == 0 && buf[i + 1] == 0x0A };
                    if nl {
                        seen += 1;
                        if seen == n {
                            hit = Some(i + 2);
                            break;
                        }
                    }
                    i += 2;
                }
            } else {
                for r in memchr::memchr_iter(b'\n', &buf) {
                    seen += 1;
                    if seen == n {
                        hit = Some(r + 1);
                        break;
                    }
                }
            }
            if let Some(rel) = hit {
                let abs = from_byte + rel as u64;
                return if abs >= p.len() { None } else { Some(abs) };
            }
            if end >= p.len() || win >= 256 * 1024 * 1024 {
                return None;
            }
            win *= 4;
        }
    }

    /// Paged: end (exclusive, before the newline) of the line at `start`,
    /// scanning at most `max_scan` bytes. Returns (end, reached_true_end).
    fn paged_line_end(&self, p: &paged::PagedFile, start: u64, max_scan: u64) -> (u64, bool) {
        let enc = self.encoding();
        let le = enc == Encoding::Utf16Le;
        let mut pos = start;
        let limit = start.saturating_add(max_scan).min(p.len());
        while pos < limit {
            let end = (pos + 1024 * 1024).min(limit);
            let buf = p.read_range(pos, end);
            if buf.is_empty() {
                return (pos, true);
            }
            if enc.is_wide() {
                let mut i = 0usize;
                while i + 1 < buf.len() {
                    let nl = if le { buf[i] == 0x0A && buf[i + 1] == 0 } else { buf[i] == 0 && buf[i + 1] == 0x0A };
                    if nl {
                        return (pos + i as u64, true);
                    }
                    i += 2;
                }
                pos += (buf.len() - buf.len() % 2) as u64;
            } else {
                if let Some(r) = memchr::memchr(b'\n', &buf) {
                    return (pos + r as u64, true);
                }
                pos += buf.len() as u64;
            }
        }
        (limit, limit >= p.len())
    }

    /// Total rows in current view (filter_map when filter active).
    pub fn view_row_count(&self) -> u64 {
        if self.filter_active {
            self.filter_map.len()
        } else if self.index.complete {
            self.index.total_lines
        } else {
            // Before index completes: estimate from size (assume ~120 bytes/line).
            self.line_count_estimate()
        }
    }

    pub fn line_count_estimate(&self) -> u64 {
        if self.index.complete {
            return self.index.total_lines;
        }
        if self.index.total_lines > 0 {
            // Partial progress: extrapolate.
            let p = self.index.progress.max(0.01);
            return ((self.index.total_lines as f64) / (p as f64)) as u64;
        }
        // No progress yet: rough byte-based estimate.
        let usable = self.size.saturating_sub(self.bom_len as u64);
        usable.div_ceil(120).clamp(1, 100_000_000)
    }

    pub fn view_row_to_line(&self, row: u64) -> Option<u64> {
        if self.filter_active {
            self.filter_map.row_to_line(row)
        } else {
            let n = self.view_row_count();
            if row < n {
                Some(row + 1)
            } else {
                None
            }
        }
    }

    /// Byte range of 1-based line, or None.
    pub fn line_byte_range(&self, line_no: u64) -> Option<(u64, u64)> {
        let start = self.line_start_bounded(line_no)?;
        let end = match &self.backing {
            Backing::Paged(p) => self.paged_line_end(p, start, u64::MAX).0,
            _ => index::line_end_offset(self.data(), start, self.encoding()),
        };
        Some((start, end))
    }

    /// Start byte of a line. While indexing, lines far past the last known
    /// checkpoint return None instead of scanning gigabytes on the UI
    /// thread (the row shows a placeholder until the indexer gets there).
    fn line_start_bounded(&self, line_no: u64) -> Option<u64> {
        if !self.index.complete {
            let last = self.index.checkpoints.last().map(|c| c.0).unwrap_or(1);
            if line_no > last + 4 * index::CHECKPOINT_LINES {
                return None;
            }
        }
        if let Backing::Paged(p) = &self.backing {
            if line_no < 1 || p.is_empty() {
                return None;
            }
            let bom = self.bom_len as u64;
            if line_no == 1 {
                return if bom < p.len() { Some(bom) } else { None };
            }
            let (cl, cb) = index::checkpoint_lookup(&self.index.checkpoints, line_no).unwrap_or((1, bom));
            if cl == line_no {
                return if cb < p.len() { Some(cb) } else { None };
            }
            return self.paged_nth_line_start(p, cb, line_no - cl);
        }
        index::byte_offset_of_line(self.data(), &self.index.checkpoints, line_no, self.encoding(), self.bom_len)
    }

    /// Decode one line (cached). Returns None when line unknown yet.
    pub fn get_line_text(&mut self, line_no: u64) -> Option<String> {
        if let Some(c) = self.cache.get(line_no) {
            return Some(c);
        }
        let (s, e) = self.line_byte_range(line_no)?;
        let owned = self.read_range(s, e);
        let bytes: &[u8] = &owned;
        // Strip trailing \r (CRLF) for display.
        let end = if !bytes.is_empty() && bytes[bytes.len() - 1] == b'\r' && !self.encoding().is_wide() {
            &bytes[..bytes.len() - 1]
        } else {
            bytes
        };
        let mut t = decode::decode_bytes(end, self.encoding());
        t = decode::strip_cr(t);
        self.cache.put(line_no, t.clone());
        Some(t)
    }

    /// Decode only the first `max_bytes` of a line for DISPLAY (viewport,
    /// results, labels). Returns (head_text, total_line_bytes, truncated).
    /// Bounded work for 100 MB lines; copy/export keep get_line_text
    /// (full). Bypasses the LRU (partials must not evict full entries).
    pub fn get_line_head(&self, line_no: u64, max_bytes: usize) -> Option<(String, u64, bool)> {
        let s = self.line_start_bounded(line_no)?;
        // Bounded end scan: a 100 MB line costs max_bytes+1, not 100 MB per
        // frame. The full length is only resolved once the line is long
        // (rare) and capped at 64 MiB of extra scan for the "+N B" label.
        let (e_head, true_end) = match &self.backing {
            Backing::Paged(p) => self.paged_line_end(p, s, max_bytes as u64 + 2),
            _ => index::line_end_bounded(self.data(), s, self.encoding(), max_bytes + 1),
        };
        let total = if true_end {
            e_head.saturating_sub(s)
        } else {
            let mut memo = self.long_ends.lock().unwrap_or_else(|p| p.into_inner());
            if memo.len() > 4096 {
                memo.clear();
            }
            let e = *memo.entry(s).or_insert_with(|| match &self.backing {
                Backing::Paged(p) => self.paged_line_end(p, s, u64::MAX).0,
                _ => index::line_end_offset(self.data(), s, self.encoding()),
            });
            e.saturating_sub(s)
        };
        let take = (total as usize).min(max_bytes);
        let owned = self.read_range(s, s + take as u64);
        if owned.len() < take {
            return None; // file shrank under us (paged): next poll remaps
        }
        let bytes: &[u8] = &owned;
        let truncated = (total as usize) > max_bytes;
        // Strip \r only at a true line end, never mid-line cut.
        let end = if !truncated
            && !bytes.is_empty()
            && bytes[bytes.len() - 1] == b'\r'
            && !self.encoding().is_wide()
        {
            &bytes[..bytes.len() - 1]
        } else {
            bytes
        };
        let mut t = decode::decode_bytes(end, self.encoding());
        t = decode::strip_cr(t);
        Some((t, total, truncated))
    }

    /// Viewport API: decode only `count` lines from `start` (1-based line).
    pub fn get_lines(&mut self, start: u64, count: usize) -> Vec<LineView> {
        let mut out = Vec::new();
        if self.filter_active {
            // Select per baris (O(log)) agar start dalam tetap murah;
            // kumpulkan dulu agar pinjam tak bentrok dengan decode &mut.
            let s = start.saturating_sub(1);
            let mut lns = Vec::new();
            for k in 0..count as u64 {
                match self.filter_map.row_to_line(s + k) {
                    Some(ln) => lns.push(ln),
                    None => break,
                }
            }
            for ln in lns {
                let text = self.get_line_text(ln).unwrap_or_default();
                let byte = self.line_byte_range(ln).map(|(b, _)| b).unwrap_or(0);
                out.push(LineView {
                    line_no: ln,
                    byte_offset: byte,
                    text,
                });
            }
            return out;
        }
        for i in 0..count {
            let ln = start + i as u64;
            if ln < 1 {
                continue;
            }
            // Stop when past known end (if index complete).
            if self.index.complete && ln > self.index.total_lines {
                break;
            }
            match self.get_line_text(ln) {
                Some(text) => {
                    let byte = self.line_byte_range(ln).map(|(b, _)| b).unwrap_or(0);
                    out.push(LineView {
                        line_no: ln,
                        byte_offset: byte,
                        text,
                    });
                }
                None => break,
            }
        }
        out
    }

    /// Goto line -> byte offset (binary search checkpoints, then sequential scan).
    pub fn goto_line_byte(&self, line_no: u64) -> Option<u64> {
        if self.is_paged() {
            return self.line_start_bounded(line_no);
        }
        index::byte_offset_of_line(
            self.data(),
            &self.index.checkpoints,
            line_no,
            self.encoding(),
            self.bom_len,
        )
    }

    /// Goto percent: line count if ready, else byte approx snapped to line start.
    pub fn goto_percent_line(&self, percent: f64) -> u64 {
        let p = percent.clamp(0.0, 100.0);
        if self.index.complete && self.index.total_lines > 0 {
            let n = ((self.index.total_lines as f64) * p / 100.0).round() as u64;
            n.clamp(1, self.index.total_lines)
        } else {
            let b = index::goto_percent_byte(self.size, p, self.bom_len);
            let snapped = self.snap_byte(b);
            // Convert snapped byte to approximate line via checkpoints (fallback estimate).
            if let Some((cl, cb)) = index::checkpoint_lookup(&self.index.checkpoints, u64::MAX) {
                // rough: lines per byte from last checkpoint
                let lpb = if cb > 0 { (cl as f64) / (cb as f64) } else { 1.0 / 120.0 };
                ((snapped as f64) * lpb).round() as u64 + 1
            } else {
                (snapped / 120) + 1
            }
        }
    }

    /// 1-based line containing byte `b`: checkpoint by byte (binary search)
    /// + newline count over the gap (<= 64 KiB once indexed).
    pub fn line_of_byte(&self, b: u64) -> u64 {
        let b = b.min(self.byte_len());
        let cps = &self.index.checkpoints;
        let i = cps.partition_point(|&(_, cb)| cb <= b);
        let (cl, cb) = if i == 0 { (1, self.bom_len as u64) } else { cps[i - 1] };
        let cb = cb.min(b);
        let gap = self.read_range(cb, b);
        let nls = if self.encoding().is_wide() {
            let le = self.encoding() == Encoding::Utf16Le;
            gap.as_chunks::<2>().0.iter()
                .filter(|u| if le { u[0] == 0x0A && u[1] == 0 } else { u[0] == 0 && u[1] == 0x0A })
                .count() as u64
        } else {
            memchr::memchr_iter(b'\n', &gap).count() as u64
        };
        cl + nls
    }

    /// Snap arbitrary byte to line start (for scrollbar-before-index).
    pub fn snap_byte(&self, byte: u64) -> u64 {
        let (enc, bom) = (self.encoding(), self.bom_len);
        self.with_data(|d| index::snap_to_line_start(d, byte, enc, bom))
    }

    /// Copy decoded range [line_start, line_end] capped at 16 MB.
    pub fn copy_range_text(&mut self, line_start: u64, line_end: u64) -> Result<String, String> {
        if line_start > line_end {
            return Err(String::from("Rentang baris tidak valid."));
        }
        // One contiguous byte span + one decode. Per-line lookups re-scan
        // from the nearest checkpoint each time, so a 1M-line block took
        // seconds-to-minutes; the span is read once.
        let (s, e) = self
            .lines_byte_span(line_start, line_end)
            .ok_or_else(|| String::from("Baris di luar jangkauan."))?;
        if e - s > COPY_CAP_BYTES as u64 {
            return Err(copy_cap_msg(e - s));
        }
        let raw = self.read_range(s, e);
        let mut t = decode::decode_bytes(&raw, self.encoding());
        drop(raw);
        if t.contains('\r') {
            t = t.replace("\r\n", "\n");
            if t.ends_with('\r') {
                t.pop();
            }
        }
        t.push('\n');
        Ok(t)
    }

    /// Byte span [start, end) of lines `lo..=hi` (end excludes the last
    /// line's newline). None while those lines are not indexed yet.
    pub fn lines_byte_span(&self, lo: u64, hi: u64) -> Option<(u64, u64)> {
        let (s, _) = self.line_byte_range(lo)?;
        let (_, e) = if hi == lo { self.line_byte_range(lo)? } else { self.line_byte_range(hi)? };
        Some((s, e.max(s)))
    }

    /// Write lines `lo..=hi` to `w` as the ORIGINAL bytes (no decode, no
    /// cap) plus a trailing newline. Returns bytes written.
    pub fn write_range_raw(&self, w: &mut impl std::io::Write, lo: u64, hi: u64) -> Result<u64, String> {
        let (s, e) = self
            .lines_byte_span(lo, hi)
            .ok_or_else(|| String::from("Baris di luar jangkauan."))?;
        // 64 MiB chunks: paged (follow) docs read through a buffer.
        let mut pos = s;
        while pos < e {
            let end = (pos + 64 * 1024 * 1024).min(e);
            let chunk = self.read_range(pos, end);
            w.write_all(&chunk).map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
            pos = end;
        }
        // Newline in the file's own encoding (UTF-16 = 2 bytes).
        let nl: &[u8] = match self.encoding() {
            decode::Encoding::Utf16Le => &[0x0A, 0x00],
            decode::Encoding::Utf16Be => &[0x00, 0x0A],
            _ => b"\n",
        };
        w.write_all(nl).map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
        Ok(e - s + nl.len() as u64)
    }

    /// Stream hits (+ context) to a new file. Never rewrites source.
    pub fn export_hits_to_file(&mut self, out_path: &Path, context: usize) -> Result<usize, String> {
        use std::io::Write;
        if self.hits.is_empty() {
            return Err(String::from("Tidak ada hasil untuk diekspor."));
        }
        let mut f = std::fs::File::create(out_path)
            .map_err(|e| format!("Gagal membuat file ekspor: {}", e))?;
        let hits = self.hits.clone();
        let total_lines = if self.index.complete {
            self.index.total_lines
        } else {
            self.line_count_estimate()
        };
        let mut written = 0usize;
        // Merge overlapping context windows to avoid duplicate lines.
        let mut next_skip_until: u64 = 0;
        for h in &hits {
            let lo = h.line.saturating_sub(context as u64).max(1);
            let hi = (h.line + context as u64).min(total_lines.max(h.line));
            for ln in lo..=hi {
                if ln <= next_skip_until {
                    continue;
                }
                if let Some(t) = self.get_line_text(ln) {
                    writeln!(f, "{}: {}", ln, t)
                        .map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
                    written += 1;
                }
            }
            next_skip_until = next_skip_until.max(hi);
        }
        Ok(written)
    }

    /// FNV-1a 64 hex pendek untuk referensi baris tiket.
    pub fn short_hash(text: &str) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in text.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        format!("{:08x}", (h >> 32) ^ (h & 0xffff_ffff))
    }

    /// Ekspor tiket Markdown 1-klik: hasil + konteks, siap paste ke Jira.
    /// Header memuat nama file, query, jumlah, konteks; tiap hit memakai
    /// pagar kode dengan baris cocok bertanda `>>> ` plus hash pendek.
    pub fn export_ticket_to_file(
        &mut self,
        out_path: &Path,
        query: &str,
        context: usize,
    ) -> Result<usize, String> {
        use std::io::Write;
        if self.hits.is_empty() {
            return Err(String::from("Tidak ada hasil untuk diekspor."));
        }
        let mut f = std::fs::File::create(out_path)
            .map_err(|e| format!("Gagal membuat file tiket: {}", e))?;
        let hits = self.hits.clone();
        let total_lines = if self.index.complete {
            self.index.total_lines
        } else {
            self.line_count_estimate()
        };
        writeln!(f, "# Laporan AsisLog").map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f).map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f, "- File: `{}`", self.file_name)
            .map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f, "- Query: `{}`", query.replace('`', "'"))
            .map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f, "- Hasil: {}", format_count(hits.len() as u64))
            .map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f, "- Konteks: +-{} baris", context)
            .map_err(|e| format!("Gagal menulis: {}", e))?;
        writeln!(f).map_err(|e| format!("Gagal menulis: {}", e))?;
        let mut written = 0usize;
        let mut next_skip_until: u64 = 0;
        for h in &hits {
            let lo = h.line.saturating_sub(context as u64).max(1);
            let hi = (h.line + context as u64).min(total_lines.max(h.line));
            let anchor = self.get_line_text(h.line).unwrap_or_default();
            writeln!(
                f,
                "## Baris {} {{#{}}}",
                format_count(h.line),
                Self::short_hash(&anchor)
            )
            .map_err(|e| format!("Gagal menulis: {}", e))?;
            writeln!(f, "```").map_err(|e| format!("Gagal menulis: {}", e))?;
            for ln in lo..=hi {
                if ln <= next_skip_until {
                    continue;
                }
                if let Some(t) = self.get_line_text(ln) {
                    if ln == h.line {
                        writeln!(f, ">>> {}", t)
                    } else {
                        writeln!(f, "    {}", t)
                    }
                    .map_err(|e| format!("Gagal menulis: {}", e))?;
                    written += 1;
                }
            }
            writeln!(f, "```").map_err(|e| format!("Gagal menulis: {}", e))?;
            writeln!(f).map_err(|e| format!("Gagal menulis: {}", e))?;
            next_skip_until = next_skip_until.max(hi);
        }
        Ok(written)
    }

    /// Find the SQL-dump block containing `line`: [start, end] (inclusive).
    /// Rules (light delimiter parser, no full SQL parsing): backward
    /// (max 5000 lines) the first `--INSERT-…` / `INSERT INTO…` wins; a `go`
    /// line on the way means the previous block ended, so start after it.
    /// Forward (max 5000 lines) the first trimmed `go` (case-insensitive) wins.
    /// Returns Indonesian error when no block is found (caller shows it).
    pub fn sql_block_range(&mut self, line: u64) -> Result<(u64, u64), String> {
        const WINDOW: u64 = 5000;
        let total = if self.index.complete {
            self.index.total_lines
        } else {
            self.line_count_estimate()
        };
        if line < 1 || line > total.max(1) {
            return Err(String::from("Baris di luar jangkauan."));
        }
        let is_go = |t: &str| t.trim().eq_ignore_ascii_case("go");
        let is_start = |t: &str| {
            let tl = t.trim_start();
            tl.starts_with("--INSERT-") || tl.starts_with("INSERT INTO")
        };
        // Backward: start marker wins; a `go` above means previous block.
        let mut start: Option<u64> = None;
        let lo = line.saturating_sub(WINDOW).max(1);
        for ln in (lo..=line).rev() {
            let t = self.get_line_text(ln).unwrap_or_default();
            if ln < line && is_go(&t) {
                start = Some(ln + 1);
                break;
            }
            if is_start(&t) {
                start = Some(ln);
                break;
            }
        }
        let start = match start {
            Some(s) => s,
            None => {
                return Err(String::from(
                    "Awal blok (--INSERT- / INSERT INTO) tidak ditemukan dalam ±5000 baris.",
                ))
            }
        };
        // Forward: closing `go` wins.
        let hi = total.min(start.saturating_add(WINDOW)).max(line);
        for ln in line.max(start)..=hi {
            let t = self.get_line_text(ln).unwrap_or_default();
            if is_go(&t) {
                return Ok((start, ln));
            }
        }
        Err(String::from(
            "Akhir blok (baris go) tidak ditemukan dalam +5000 baris.",
        ))
    }

    /// Generic block finder for transaction / checkpoint dumps.
    /// `Transaction`: backward `--BEGIN TRANSACTION`/`BEGIN TRANSACTION`,
    /// forward first `COMMIT WORK`/`ROLLBACK WORK`/`go` (case-insensitive).
    /// `Checkpoint`: backward `--START CHECKPOINT`, forward `--FINISH CHECKPOINT`.
    /// Windows ±100.000 lines; errors are Indonesian.
    pub fn block_range(&mut self, line: u64, kind: BlockKind) -> Result<(u64, u64, String), String> {
        const WINDOW: u64 = 100_000;
        let total = if self.index.complete {
            self.index.total_lines
        } else {
            self.line_count_estimate()
        };
        if line < 1 || line > total.max(1) {
            return Err(String::from("Baris di luar jangkauan."));
        }
        let up = |t: &str| t.trim().to_ascii_uppercase();
        let (starts, ends): (&[&str], &[&str]) = match kind {
            BlockKind::Transaction => (
                &["--BEGIN TRANSACTION", "BEGIN TRANSACTION"],
                &["COMMIT WORK", "ROLLBACK WORK", "GO"],
            ),
            BlockKind::Checkpoint => (&["--START CHECKPOINT"], &["--FINISH CHECKPOINT"]),
        };
        let is_start = |t: &str| {
            let u = up(t);
            starts.iter().any(|s| u.starts_with(s))
        };
        let is_end = |t: &str| {
            let u = up(t);
            ends.iter().any(|s| {
                if *s == "GO" {
                    u == "GO"
                } else {
                    u.starts_with(s)
                }
            })
        };
        let lo = line.saturating_sub(WINDOW).max(1);
        let mut start: Option<u64> = None;
        for ln in (lo..=line).rev() {
            let t = self.get_line_text(ln).unwrap_or_default();
            if ln < line {
                // Batas blok sebelumnya (akhir) → mulai setelahnya.
                let u = up(&t);
                let prev_end = match kind {
                    BlockKind::Transaction => {
                        u.starts_with("COMMIT WORK")
                            || u.starts_with("ROLLBACK WORK")
                            || u == "GO"
                    }
                    BlockKind::Checkpoint => u.starts_with("--FINISH CHECKPOINT"),
                };
                if prev_end {
                    start = Some((ln + 1).min(line));
                    break;
                }
            }
            if is_start(&t) {
                start = Some(ln);
                break;
            }
        }
        let start = match start {
            Some(s) => s,
            None => {
                return Err(match kind {
                    BlockKind::Transaction => String::from(
                        "Awal transaksi (BEGIN TRANSACTION) tidak ditemukan dalam ±100.000 baris.",
                    ),
                    BlockKind::Checkpoint => String::from(
                        "Awal checkpoint (--START CHECKPOINT) tidak ditemukan dalam ±100.000 baris.",
                    ),
                })
            }
        };
        let hi = total.min(start.saturating_add(WINDOW)).max(line);
        for ln in line.max(start)..=hi {
            let t = self.get_line_text(ln).unwrap_or_default();
            if is_end(&t) {
                let desc = match kind {
                    BlockKind::Transaction => format!(
                        "Transaksi baris {}–{}",
                        format_count(start),
                        format_count(ln)
                    ),
                    BlockKind::Checkpoint => format!(
                        "Checkpoint baris {}–{}",
                        format_count(start),
                        format_count(ln)
                    ),
                };
                return Ok((start, ln, desc));
            }
        }
        Err(String::from(
            "Akhir blok tidak ditemukan dalam +100.000 baris.",
        ))
    }

    /// Export decoded range [a, b] as plain lines (no numbers) for SQL use.
    pub fn export_range_to_file(
        &mut self,
        out_path: &Path,
        a: u64,
        b: u64,
    ) -> Result<usize, String> {
        use std::io::Write;
        if a < 1 || b < a {
            return Err(String::from("Rentang baris tidak valid."));
        }
        // Safety cap: at most ~50 MB decoded.
        if b - a > 1_000_000 {
            return Err(String::from("Rentang terlalu besar (maks ~1 juta baris)."));
        }
        let mut f = std::fs::File::create(out_path)
            .map_err(|e| format!("Gagal membuat file ekspor: {}", e))?;
        let mut n = 0usize;
        for ln in a..=b {
            let t = self
                .get_line_text(ln)
                .ok_or_else(|| String::from("Baris di luar jangkauan."))?;
            writeln!(f, "{}", t).map_err(|e| format!("Gagal menulis ekspor: {}", e))?;
            n += 1;
        }
        Ok(n)
    }

    pub fn toggle_bookmark(&mut self, line: u64) {        if let Some(i) = self.bookmarks.iter().position(|b| b.line == line) {
            self.bookmarks.remove(i);
            self.status = format!("Penanda baris {} dihapus.", line);
        } else {
            let byte = self.line_byte_range(line).map(|(b, _)| b).unwrap_or(0);
            // Label cukup 60 karakter pertama: decode kepala saja (baris
            // raksasa tak perlu di-decode penuh untuk label).
            let head = self
                .get_line_head(line, 256)
                .map(|(t, _, _)| t)
                .unwrap_or_default();
            let label: String = head.chars().take(60).collect();
            self.bookmarks.push(Bookmark {
                line,
                byte,
                label,
                color: BookmarkColor::Default,
            });
            self.bookmarks.sort_by_key(|b| b.line);
            self.status = format!("Penanda ditambahkan di baris {}.", line);
        }
    }

    /// Legacy location (next to the log). Still read for compatibility,
    /// never written any more.
    pub fn legacy_sidecar_path(&self) -> PathBuf {
        let mut s = self.path.as_os_str().to_owned();
        s.push(".asisidx");
        PathBuf::from(s)
    }

    /// Sidecar in the per-user cache dir, keyed by a stable FNV-1a hash of
    /// the absolute path (falls back to the legacy path without a cache dir).
    pub fn sidecar_path(&self) -> PathBuf {
        let abs = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in abs.to_string_lossy().as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        match crate::store::cache_dir() {
            Some(dir) => dir.join(format!("{:016x}-{}.asisidx", h, sanitize_name(&self.file_name))),
            None => self.legacy_sidecar_path(),
        }
    }

    pub fn try_load_sidecar(&mut self) {
        let wide = self.encoding().is_wide();
        for sc in [self.sidecar_path(), self.legacy_sidecar_path()] {
            if let Some(idx) = index::load_sidecar_enc(&sc, self.size, self.mtime, wide)
                && (idx.checkpoints.first().map(|c| c.1) == Some(self.bom_len as u64)
                    || idx.checkpoints.is_empty())
                {
                    self.index = idx;
                    self.status = String::from("Indeks sisi dimuat.");
                    return;
                }
        }
    }

    pub fn save_sidecar(&self) {
        // Tiny files reindex instantly: no sidecar clutter for them.
        if self.index.complete && !self.index.checkpoints.is_empty() && self.size >= 8 * 1024 * 1024 {
            let p = self.sidecar_path();
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = index::save_sidecar_enc(&p, &self.index, self.size, self.mtime, self.encoding().is_wide());
        }
    }

    /// Apply a completed background index.
    pub fn apply_index(&mut self, idx: SparseIndex) {
        self.index = idx;
        if self.index.complete {
            self.status = format!(
                "Indeks selesai: {} baris.",
                format_count(self.index.total_lines)
            );
            self.save_sidecar();
        }
    }

    /// Merge a partial background index (new checkpoints only). Keeps the
    /// provisional head checkpoints; appends strictly increasing entries.
    pub fn apply_index_delta(&mut self, delta: &[(u64, u64)], lines_so_far: u64, progress: f32) {
        if self.index.complete {
            return;
        }
        for &(l, b) in delta {
            let last = self.index.checkpoints.last().copied().unwrap_or((0, 0));
            if self.index.checkpoints.is_empty() || (l > last.0 && b > last.1) {
                self.index.checkpoints.push((l, b));
            }
        }
        self.index.total_lines = self.index.total_lines.max(lines_so_far);
        self.index.progress = progress;
    }

    /// Remap after file grew; caller must have updated size/mtime.
    pub fn remap(&mut self) -> Result<(), String> {
        let md = std::fs::metadata(&self.path)
            .map_err(|e| format!("Gagal membaca metadata '{}': {}", self.path.display(), e))?;
        self.size = md.len();
        self.mtime = md.modified().ok();
        if self.size == 0 {
            self.backing = Backing::Empty;
            self.index = SparseIndex {
                checkpoints: Vec::new(),
                total_lines: 0,
                total_bytes: 0,
                complete: true,
                progress: 1.0,
            };
            self.cache.clear();
            return Ok(());
        }
        self.backing = if self.follow {
            let p = paged::PagedFile::open(&self.path)
                .map_err(|e| format!("Gagal memetakan ulang '{}': {}", self.path.display(), e))?;
            Backing::Paged(Arc::new(p))
        } else {
            let m = mmap::open_mmap(&self.path)
                .map_err(|e| format!("Gagal memetakan ulang '{}': {}", self.path.display(), e))?;
            Backing::Mapped(Arc::new(m))
        };
        self.cache.clear();
        self.long_ends.lock().unwrap_or_else(|p| p.into_inner()).clear();
        Ok(())
    }

    /// Reopen from start after rotation/truncate.
    pub fn reopen_after_rotate(&mut self) -> Result<(), String> {
        self.remap()?;
        self.index = SparseIndex::empty();
        self.build_provisional_index();
        self.hits.clear();
        self.filter_map.clear();
        self.bookmarks.retain(|b| b.byte < self.size);
        self.status = String::from("File dipotong/dirotasi — dibuka ulang dari awal.");
        Ok(())
    }

    /// Index only the new tail after append (remap already done).
    /// Scans from old_total_bytes to EOF counting newlines, appending checkpoints.
    pub fn index_tail(&mut self, old_bytes: u64, old_lines: u64) {
        // Paged (follow) docs map transiently for this bulk scan only.
        let holder = self.bulk_map();
        let data: &[u8] = holder.as_deref().map(|m| &m[..]).unwrap_or(&[]);
        let enc = self.encoding();
        let bom_len = self.bom_len;
        if enc.is_wide() {
            // Incremental: rescan from the last checkpoint (a true line start)
            // to EOF. Exact regardless of old_lines; cost = tail only.
            let le = enc == Encoding::Utf16Le;
            let len = data.len();
            let mut checkpoints = std::mem::take(&mut self.index.checkpoints);
            if checkpoints.is_empty() {
                checkpoints.push((1, bom_len as u64));
            }
            let (mut line, pos) = *checkpoints.last().unwrap_or(&(1, bom_len as u64));
            let mut last = (line, pos);
            let mut i = pos as usize;
            if !(i.saturating_sub(bom_len)).is_multiple_of(2) {
                i += 1;
            }
            let mut ends_nl = false;
            while i + 1 < len {
                let is_nl = if le {
                    data[i] == 0x0A && data[i + 1] == 0x00
                } else {
                    data[i] == 0x00 && data[i + 1] == 0x0A
                };
                if is_nl {
                    line += 1;
                    let next = (i + 2) as u64;
                    ends_nl = next >= len as u64;
                    if next < len as u64
                        && (line - last.0 >= index::CHECKPOINT_LINES || next - last.1 >= index::CHECKPOINT_BYTES)
                    {
                        checkpoints.push((line, next));
                        last = (line, next);
                    }
                } else {
                    ends_nl = false;
                }
                i += 2;
            }
            let total_lines = if len <= bom_len {
                0
            } else if ends_nl {
                line - 1
            } else {
                line
            };
            self.index = SparseIndex {
                checkpoints,
                total_lines,
                total_bytes: len as u64,
                complete: true,
                progress: 1.0,
            };
            return;
        }
        let mut checkpoints = std::mem::take(&mut self.index.checkpoints);
        if checkpoints.is_empty() {
            checkpoints.push((1, bom_len as u64));
        }
        let mut line = old_lines.max(1);
        // If old file ended without newline, the next bytes continue the same line;
        // if it ended with newline, next bytes start a new line already counted?
        // Our total_lines counts lines (not newlines), so appending after trailing
        // newline means old_lines is exact; scanning newlines adds lines.
        let mut last = checkpoints.last().copied().unwrap_or((1, self.bom_len as u64));
        let start = (old_bytes as usize).min(data.len());
        // If old file did not end with newline and we continue, first newline ends `line`.
        for r in memchr::memchr_iter(b'\n', &data[start..]) {
            let i = start + r;
            line += 1;
            let next = (i + 1) as u64;
            if next < data.len() as u64
                && (line - last.0 >= index::CHECKPOINT_LINES || next - last.1 >= index::CHECKPOINT_BYTES)
            {
                checkpoints.push((line, next));
                last = (line, next);
            }
        }
        // Trailing-newline accounting (must mirror build_full exactly):
        // total = newlines(whole file) + (ends_with_\n ? 0 : 1).
        // The loop above added one per scanned \n onto old_lines, where
        // old_lines already follows the same convention. Net correction:
        // - new region ends with \n, old file did NOT  -> subtract 1
        //   (first \n only closed the old unterminated line);
        // - new region does NOT end with \n, old file DID -> add 1
        //   (fresh unterminated tail line);
        // - otherwise the loop total is already exact (the old code
        //   always subtracted on trailing \n, undercounting by 1 on
        //   every clean append like "…\n" + "…\n").
        let old_ends_nl = start > 0 && data[start - 1] == b'\n';
        let new_ends_nl = !data.is_empty() && data[data.len() - 1] == b'\n';
        let mut total_lines = line;
        if new_ends_nl && !old_ends_nl {
            total_lines = total_lines.saturating_sub(1);
            if total_lines == 0 && !data.is_empty() {
                total_lines = 1;
            }
        } else if !new_ends_nl && old_ends_nl && !data.is_empty() {
            total_lines += 1;
        }
        // Reconcile with full-scan convention for small drift: if checkpoints empty-ish,
        // trust computed.
        self.index = SparseIndex {
            checkpoints,
            total_lines,
            total_bytes: data.len() as u64,
            complete: true,
            progress: 1.0,
        };
    }

    fn build_provisional_index(&mut self) {
        // Paged (follow) docs map transiently for this bulk scan only.
        let holder = self.bulk_map();
        let data: &[u8] = holder.as_deref().map(|m| &m[..]).unwrap_or(&[]);
        if data.is_empty() {
            return;
        }
        // Scan first 1 MiB synchronously for instant first paint.
        let n = data.len().min(1024 * 1024);
        let part = &data[..n];
        let enc = self.encoding();
        let bom_len = self.bom_len;
        let full = index::build_full(part, enc, bom_len);
        // Provisional: checkpoints valid, totals are lower bounds.
        let complete = (n == data.len()) && full.complete;
        self.index = SparseIndex {
            checkpoints: full.checkpoints,
            total_lines: if complete {
                full.total_lines
            } else {
                // estimate until background finishes
                full.total_lines.max(1)
            },
            total_bytes: data.len() as u64,
            complete: false,
            progress: (n as f32) / (data.len() as f32),
        };
        if complete {
            // Small file: just take the full index.
            let real = index::build_full(data, enc, self.bom_len);
            self.index = real;
        }
    }

    // ---------- timestamp jump support ----------

    /// Parse timestamp prefix of a decoded line to unix seconds (best effort).
    /// Supports `YYYY-MM-DD HH:MM:SS`, `YYYY/MM/DD HH:MM:SS`, ISO `YYYY-MM-DDTHH:MM:SS`.
    pub fn parse_timestamp_prefix(line: &str) -> Option<i64> {
        let b = line.as_bytes();
        if b.len() < 19 {
            return None;
        }
        // Normalize separator at [10]: ' ', 'T', '/' etc.
        let y: i32 = std::str::from_utf8(b.get(0..4)?).ok()?.parse().ok()?;
        let sep1 = b.get(4)?;
        if *sep1 != b'-' && *sep1 != b'/' {
            return None;
        }
        let mo: i32 = std::str::from_utf8(b.get(5..7)?).ok()?.parse().ok()?;
        let sep2 = b.get(7)?;
        if *sep2 != b'-' && *sep2 != b'/' {
            return None;
        }
        let d: i32 = std::str::from_utf8(b.get(8..10)?).ok()?.parse().ok()?;
        let sep3 = *b.get(10)?;
        if sep3 != b' ' && sep3 != b'T' {
            return None;
        }
        let hh: i32 = std::str::from_utf8(b.get(11..13)?).ok()?.parse().ok()?;
        if *b.get(13)? != b':' {
            return None;
        }
        let mm: i32 = std::str::from_utf8(b.get(14..16)?).ok()?.parse().ok()?;
        if *b.get(16)? != b':' {
            return None;
        }
        let ss: i32 = std::str::from_utf8(b.get(17..19)?).ok()?.parse().ok()?;
        if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
            return None;
        }
        Some(days_to_unix(y, mo, d) + (hh as i64) * 3600 + (mm as i64) * 60 + ss as i64)
    }
}

fn days_to_unix(y: i32, m: i32, d: i32) -> i64 {
    // Days since 1970-01-01 (Howard Hinnant algorithm, no chrono dep).
    let mut yy = y as i64;
    let mut mm = m as i64;
    if mm <= 2 {
        yy -= 1;
        mm += 12;
    }
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * (mm - 3) + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    days * 86400
}

/// Format counts Indonesian style with dot thousands separator.
/// File-name fragment safe for cache file names (readability only).
fn sanitize_name(name: &str) -> String {
    name.chars()
        .take(40)
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out.chars().rev().collect()
}

/// Human file size Indonesian (KB/MB/GB with comma decimal).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    let s = if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    };
    s.replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_doc_with_text(text: &str) -> Doc {
        // Build a Doc backed by an anonymous mmap-like buffer.
        // We write to a temp file then open (uses real mmap path).
        let mut p = std::env::temp_dir();
        p.push(format!("asislog-test-{}.log", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
        std::fs::write(&p, text).unwrap();
        let doc = Doc::open(p.clone()).unwrap();
        // Complete the index synchronously for tests.
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(doc.sidecar_path());
        doc
    }

    /// index_tail must agree with a fresh full scan for every
    /// termination shape (the old code undercounted clean appends by 1
    /// and overcounted fresh unterminated tails).
    #[test]
    fn index_tail_matches_full_scan_oracle() {
        fn check(old: &str, app: &str) {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("t.log");
            std::fs::write(&p, old).unwrap();
            let mut doc = Doc::open(p.clone()).unwrap();
            let full_old = index::build_full(doc.data(), doc.encoding(), doc.bom_len);
            doc.apply_index(full_old);
            let old_bytes = doc.size;
            let old_lines = doc.index.total_lines;
            {
                use std::io::Write as _;
                let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
                f.write_all(app.as_bytes()).unwrap();
                f.sync_all().unwrap();
            }
            doc.remap().unwrap();
            doc.index_tail(old_bytes, old_lines);
            let expect = index::build_full(doc.data(), doc.encoding(), doc.bom_len);
            assert_eq!(
                doc.index.total_lines, expect.total_lines,
                "lines old={:?} app={:?}",
                old, app
            );
            if expect.total_lines == 0 {
                return;
            }
            for ln in [1, expect.total_lines / 2 + 1, expect.total_lines] {
                let a = index::line_byte_range(
                    doc.data(),
                    &doc.index.checkpoints,
                    ln,
                    doc.encoding(),
                    doc.bom_len,
                );
                let b = index::line_byte_range(
                    doc.data(),
                    &expect.checkpoints,
                    ln,
                    doc.encoding(),
                    doc.bom_len,
                );
                assert_eq!(a, b, "line {} old={:?} app={:?}", ln, old, app);
            }
        }
        check("a\nb\n", "c\nd\n"); // clean append (reported off-by-one)
        check("a\nb\n", "c\nd"); // unterminated tail
        check("a\nb", "c\nd\n"); // old unterminated, clean finish
        check("a\nb", "c"); // continued partial line
        check("a\n", ""); // empty append
        check("", "x\ny\n"); // append to empty file
        check("solo", ""); // single unterminated line, no append
    }

    #[test]
    fn viewport_only_decodes_visible() {        let mut d = make_doc_with_text("a\nb\nc\n");
        // Force complete index like background would.
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        let v = d.get_lines(2, 2);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].line_no, 2);
        assert_eq!(v[0].text, "b");
    }

    #[test]
    fn giant_line_head_bounded_copy_full() {
        // 1 baris 10 MB di antara baris normal (kasus INSERT minified).
        let mut text = String::from("first\n");
        text.push_str(&"X".repeat(10 * 1024 * 1024));
        text.push_str("\nlast\n");
        let mut d = make_doc_with_text(&text);
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        assert_eq!(d.index.total_lines, 3);
        // Display: kepala terbatas + flag + total tepat.
        let (head, total, trunc) = d.get_line_head(2, HEAD_BYTES).unwrap();
        assert!(trunc);
        assert_eq!(total, 10 * 1024 * 1024);
        assert!(head.len() <= HEAD_BYTES + 4, "head bytes={}", head.len());
        // Baris normal tak terpotong.
        let (h1, _, t1) = d.get_line_head(1, HEAD_BYTES).unwrap();
        assert!(!t1);
        assert_eq!(h1, "first");
        // Salin/ekspor tetap penuh (klon tampilan tak memotong data).
        let all = d.get_line_text(2).unwrap();
        assert_eq!(all.len(), 10 * 1024 * 1024);
        // Label penanda dari kepala: 60 karakter pertama, tanpa decode sia-sia.
        d.toggle_bookmark(2);
        assert_eq!(d.bookmarks[0].label.len(), 60);
    }

    #[test]
    fn copy_cap() {
        let mut d = make_doc_with_text("hello\nworld\n");
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        assert!(d.copy_range_text(1, 2).is_ok());
    }

    #[test]
    fn timestamp_parse() {
        let t = Doc::parse_timestamp_prefix("2026-09-03 13:41:02 ERROR x");
        assert!(t.is_some());
        assert!(Doc::parse_timestamp_prefix("no timestamp here").is_none());
    }

    fn make_sql_doc() -> Doc {
        let text = "--INSERT-001\nINSERT INTO T (a, b)\nVALUES (1, 2)\ngo\nINFO ok\n--INSERT-002\nINSERT INTO T (a)\nVALUES (3)\nGO\n";
        let mut d = make_doc_with_text(text);
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        d
    }

    #[test]
    fn sql_block_from_values_line() {
        let mut d = make_sql_doc();
        // VALUES line 3 -> block 2..4
        assert_eq!(d.sql_block_range(3), Ok((2, 4)));
    }

    #[test]
    fn sql_block_from_go_line_and_second_block() {
        let mut d = make_sql_doc();
        assert_eq!(d.sql_block_range(4), Ok((2, 4)));
        // Uppercase GO also closes.
        assert_eq!(d.sql_block_range(8), Ok((7, 9)));
    }

    #[test]
    fn sql_block_missing_markers_errors() {
        let mut d = make_doc_with_text("INFO a\nINFO b\nINFO c\n");
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        assert!(d.sql_block_range(2).is_err());
    }

    fn make_tx_doc() -> Doc {
        let text = "--START CHECKPOINT\n--BEGIN TRANSACTION\nINSERT INTO T VALUES (1)\nCOMMIT WORK\ngo\n--FINISH CHECKPOINT\nINFO x\n";
        let mut d = make_doc_with_text(text);
        let full = index::build_full(d.data(), d.encoding(), d.bom_len);
        d.apply_index(full);
        d
    }

    #[test]
    fn transaction_block_range() {
        let mut d = make_tx_doc();
        let (a, b, _) = d.block_range(3, BlockKind::Transaction).unwrap();
        assert_eq!((a, b), (2, 4));
    }

    #[test]
    fn checkpoint_block_range() {
        let mut d = make_tx_doc();
        let (a, b, _) = d.block_range(3, BlockKind::Checkpoint).unwrap();
        assert_eq!((a, b), (1, 6));
    }

    #[test]
    fn export_range_plain_lines() {
        let mut d = make_sql_doc();
        let mut p = std::env::temp_dir();
        p.push(format!("asislog-range-{}.sql", std::process::id()));
        let n = d.export_range_to_file(&p, 2, 4).unwrap();
        assert_eq!(n, 3);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("INSERT INTO"));
        assert!(!text.contains("2: "));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn ticket_export_markdown() {
        use crate::engine::search::Hit;
        let mut d = make_sql_doc();
        d.hits = vec![Hit { line: 2, byte: 0, col_start: 0, col_end: 6 }];
        let mut p = std::env::temp_dir();
        p.push(format!("asislog-ticket-{}.md", std::process::id()));
        let n = d.export_ticket_to_file(&p, "INSERT", 1).unwrap();
        assert_eq!(n, 3); // lines 1..=3
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("# Laporan AsisLog"));
        assert!(text.contains("- Query: `INSERT`"));
        assert!(text.contains("## Baris 2 {#"));
        assert!(text.contains(">>> INSERT INTO"));
        assert!(text.contains("```"));
        let _ = std::fs::remove_file(&p);
    }

    /// Follow mode switches to the paged backing: identical line access,
    /// no long-lived mapping (the writer can truncate in place), and the
    /// doc recovers after remap.
    #[test]
    fn paged_backing_matches_mapped_and_allows_truncate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("live.log");
        let mut data = String::new();
        for i in 0..20_000 {
            data.push_str(&format!("2026-10-15 INFO baris {} {}\r\n", i, "x".repeat(i % 50)));
        }
        data.push_str(&"L".repeat(100_000)); // giant unterminated tail line
        std::fs::write(&p, &data).unwrap();
        let mut d = Doc::open(p.clone()).unwrap();
        d.apply_index(index::build_full(d.data(), d.encoding(), d.bom_len));
        let lines: Vec<u64> = vec![1, 2, 1023, 1024, 1025, 7777, 19_999, 20_000, 20_001];
        let mapped: Vec<_> = lines.iter().map(|&l| (d.line_byte_range(l), d.get_line_head(l, 64))).collect();
        d.follow = true;
        d.sync_backing();
        assert!(d.is_paged());
        assert!(d.data().is_empty(), "no long-lived mapping in follow mode");
        let paged: Vec<_> = lines.iter().map(|&l| (d.line_byte_range(l), d.get_line_head(l, 64))).collect();
        assert_eq!(mapped, paged);
        assert_eq!(d.get_line_text(20_000).unwrap(), "2026-10-15 INFO baris 19999 ".to_string() + &"x".repeat(19_999 % 50));
        // The writer truncates in place while the tab follows (copytruncate).
        std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(0).expect("truncate while following");
        std::fs::write(&p, "baru 1\nbaru 2\n").unwrap();
        d.reopen_after_rotate().unwrap();
        assert!(d.is_paged());
        assert_eq!(d.get_line_text(2).as_deref(), Some("baru 2"));
        // Follow off => back to the mapping.
        d.follow = false;
        d.sync_backing();
        assert!(!d.is_paged() && !d.data().is_empty());
    }
}
