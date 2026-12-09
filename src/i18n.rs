// English comments: i18n Language switch (Indonesian / English), portable, no installer.
// UI default is Indonesian (backward compatible). English via toolbar switch,
// persisted in config.json as "id" / "en".
// Third+ locales arrive as EXTERNAL JSON overrides (path in config):
// {"Buka": "Open", ...} consulted before the built-in table, so a dozen
// locales ship without code changes. Values are leaked once (bounded).

use std::collections::HashMap;

/// External locale overrides: Indonesian source -> replacement text.
/// Applied to BOTH built-in languages (an override replaces the string).
static LOCALE_OVR: std::sync::LazyLock<
    std::sync::RwLock<std::collections::HashMap<String, &'static str>>,
> = std::sync::LazyLock::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

fn locale_override(id: &str) -> Option<&'static str> {
    LOCALE_OVR.read().ok()?.get(id).copied()
}

/// Install/replace the whole override table (e.g. from a locale file).
/// Empty values are dropped (fall back to built-in).
pub fn set_locale_overrides(map: std::collections::HashMap<String, String>) {
    let mut ovr = HashMap::new();
    for (k, v) in map {
        if v.trim().is_empty() {
            continue;
        }
        ovr.insert(k, Box::leak(v.into_boxed_str()) as &'static str);
    }
    if let Ok(mut w) = LOCALE_OVR.write() {
        *w = ovr;
    }
}

/// Drop all overrides (back to built-in ID/EN).
pub fn clear_locale_overrides() {
    if let Ok(mut w) = LOCALE_OVR.write() {
        w.clear();
    }
}

/// Number of active overrides (shown in Options).
pub fn locale_override_count() -> usize {
    LOCALE_OVR.read().map(|r| r.len()).unwrap_or(0)
}

/// Load overrides from a JSON object file `{"source": "text", ...}`.
/// Returns the number of entries installed.
pub fn load_locale_file(path: &std::path::Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Gagal membaca locale: {}", e))?;
    // TSV (same format as the built-in src/locale/en.tsv) or JSON object.
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("tsv")) {
        let map: std::collections::HashMap<String, String> = parse_locale_tsv(&text).into_iter().collect();
        let n = map.len();
        set_locale_overrides(map);
        return Ok(n);
    }
    let map: std::collections::HashMap<String, String> = serde_json::from_str(&text)
        .map_err(|_| String::from("Locale JSON tidak valid (perlu {\"sumber\": \"teks\"})."))?;
    let n = map.len();
    set_locale_overrides(map);
    Ok(n)
}

/// Built-in English table: data file `src/locale/en.tsv` (embedded at
/// compile time; `source<TAB>english`, escapes `\t \n \\`, `#` comments).
/// The same shape as an external locale file, so translators edit data,
/// not Rust code. First occurrence of a key wins.
pub const EN_TSV: &str = include_str!("locale/en.tsv");

/// Unescape one TSV cell (`\t`, `\n`, `\\`).
fn tsv_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Parse a locale TSV into (source, text) pairs.
pub fn parse_locale_tsv(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once('\t'))
        .map(|(k, v)| (tsv_unescape(k), tsv_unescape(v)))
        .collect()
}

fn en_table() -> &'static HashMap<String, String> {
    static T: std::sync::LazyLock<HashMap<String, String>> = std::sync::LazyLock::new(|| {
        let mut m = HashMap::new();
        for (k, v) in parse_locale_tsv(EN_TSV) {
            m.entry(k).or_insert(v);
        }
        m
    });
    &T
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    #[default]
    Id,
    En,
}

impl Lang {
    pub fn from_key(s: &str) -> Lang {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "english" | "inggris" => Lang::En,
            _ => Lang::Id,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Lang::Id => "id",
            Lang::En => "en",
        }
    }

    /// Display name in its own language (for the combo box).
    pub fn label(self) -> &'static str {
        match self {
            Lang::Id => "Indonesia",
            Lang::En => "English",
        }
    }

    /// Best-effort OS locale for FIRST RUN only (no saved `lang` in config).
    /// Env-based, zero new dependencies (portable constraint): explicit
    /// `ASISLOG_LANG` wins, then `LANGUAGE` (colon-separated priority),
    /// `LC_ALL`, `LANG`, `LC_MESSAGES`. `en*` → En, `id*`/`ms*` → Id,
    /// `C`/`POSIX`/empty → keep looking, any other known locale → En
    /// (lingua franca beats an untranslated default), nothing found →
    /// Id (historical default).
    /// Known limitation: Windows display language is invisible without OS
    /// APIs (no std-only way); Windows users without these vars set keep
    /// the Indonesian default and switch once in the toolbar.
    pub fn detect_system_lang() -> Lang {
        Self::detect_from_env(&["ASISLOG_LANG", "LANGUAGE", "LC_ALL", "LANG", "LC_MESSAGES"])
    }

    fn detect_from_env(keys: &[&str]) -> Lang {
        for key in keys {
            let Ok(v) = std::env::var(key) else { continue };
            for part in v.split(':') {
                let tag = part.trim().to_ascii_lowercase();
                let lang = tag.split(['_', '.', '@']).next().unwrap_or("");
                match lang {
                    "en" => return Lang::En,
                    "id" | "ms" => return Lang::Id,
                    "" | "c" | "posix" => continue,
                    _ => return Lang::En,
                }
            }
        }
        Lang::Id
    }

    /// Name for an auto-created quick-label highlight set.
    /// Stored in config as ordinary data; old configs may hold either
    /// language's name, so callers must accept both (see toggle_label).
    pub fn quick_set_name(self) -> &'static str {
        match self {
            Lang::Id => "Cepat",
            Lang::En => "Quick",
        }
    }

    /// Display name for a stored monospace-font choice.
    /// Storage stays stable (`Bawaan` from old configs); only display
    /// is localized, in both directions.
    pub fn font_name(self, stored: &str) -> &str {
        match (self, stored) {
            (Lang::En, "Bawaan") => "Default",
            (Lang::Id, "Default") => "Bawaan",
            _ => stored,
        }
    }

    /// Format a translated template with `{}` placeholders.
    /// Use instead of `format!(lang.tr(..), ..)` (which Rust rejects:
    /// format string must be a literal). Replaces `{}` left-to-right.
    pub fn f1(self, id: &str, a: impl ToString) -> String {
        self.tr(id).replacen("{}", &a.to_string(), 1)
    }
    pub fn f2(self, id: &str, a: impl ToString, b: impl ToString) -> String {
        let t = self.tr(id).replacen("{}", &a.to_string(), 1);
        t.replacen("{}", &b.to_string(), 1)
    }
    pub fn f3(self, id: &str, a: impl ToString, b: impl ToString, c: impl ToString) -> String {
        let t = self.tr(id).replacen("{}", &a.to_string(), 1);
        let t = t.replacen("{}", &b.to_string(), 1);
        t.replacen("{}", &c.to_string(), 1)
    }
    pub fn f4(
        self,
        id: &str,
        a: impl ToString,
        b: impl ToString,
        c: impl ToString,
        d: impl ToString,
    ) -> String {
        let t = self.tr(id).replacen("{}", &a.to_string(), 1);
        let t = t.replacen("{}", &b.to_string(), 1);
        let t = t.replacen("{}", &c.to_string(), 1);
        t.replacen("{}", &d.to_string(), 1)
    }

    /// Translate an Indonesian source string (or template with `{}`/`{:...}`).
    /// Unknown keys fall back to the Indonesian source (forward compatible).
    /// External locale overrides win over everything (both languages).
    pub fn tr(self, id: &str) -> &str {
        if let Some(s) = locale_override(id) {
            return s;
        }
        if self == Lang::Id {
            return id;
        }
        en_table().get(id).map(|s| s.as_str()).unwrap_or(id)
    }

    /// Translate an already-formatted status line (engine messages).
    /// Order: exact key → prefix → full-template match → fallback.
    /// Templates let formatted messages (`format!` values baked in) translate
    /// without threading UI language into the engine: literals must match
    /// exactly, gaps (`{}`) capture free text in order.
    pub fn tr_status(self, msg: &str) -> String {
        if self == Lang::Id {
            return msg.to_string();
        }
        // Exact static hits first.
        let exact = self.tr(msg);
        if exact != msg {
            return exact.to_string();
        }
        const PREFIXES: &[(&str, &str)] = &[
            // NOTE: no prefix here may shadow a TEMPLATE_PAIRS shape with a
            // worse partial translation (locked by test). Prefix rests must
            // already be language-neutral (paths, numbers, English IO errors).
            ("Gagal membuka Explorer", "Failed to open Explorer"),
            ("Gagal membuka Finder", "Failed to open Finder"),
            ("Gagal membuka folder", "Failed to open folder"),
            ("Gagal membuka aplikasi default", "Failed to open default app"),
            ("Membuka ", "Opening "),
            ("File favorit tak ditemukan", "Favorite file not found"),
            ("Gagal ", "Failed "),
            ("Tidak ada ", "No "),
            ("Belum ada ", "No "),
            ("Hasil disalin", "Results copied"),
            ("Baris disalin", "Line copied"),
            ("50 baris disalin", "50 lines copied"),
            ("Filter diterapkan: ", "Filter applied: "),
            ("Rentang tidak valid", "Invalid range"),
            ("Pencarian dibatalkan", "Search cancelled"),
            ("Ekspor dibatalkan", "Export cancelled"),
            ("Ekspor berjalan", "Export running"),
            ("Mencari…", "Searching…"),
            ("Mengindeks ", "Indexing "),
            ("Mengunduh…", "Downloading…"),
            ("LIVE dijeda", "LIVE paused"),
            ("memantau tiap 500 ms", "watching every 500 ms"),
            ("Layar Penuh aktif", "Full Screen on"),
            ("Layar Penuh dinonaktifkan", "Full Screen off"),
            ("Zoom ", "Zoom "),
            ("File dipotong/dirotasi", "File truncated/rotated"),
            ("File bertambah", "File grew"),
            ("Disalin ", "Copied "),
            ("Ketik query dulu", "Type a query first"),
            ("Kembali ke lokasi", "Back to location"),
            ("Maju ke lokasi", "Forward to location"),
            ("Riwayat file dikosongkan", "File history cleared"),
            ("Nama preset tidak boleh kosong", "Preset name cannot be empty"),
            ("Nama set tidak boleh kosong", "Set name cannot be empty"),
            ("Set dengan nama itu sudah ada", "A set with that name already exists"),
            ("Set penuh", "Set is full"),
            ("Buat/pilih set dulu", "Create/select a set first"),
            ("Pencarian regex tidak dapat dijadikan filter", "Regex search cannot be converted"),
            ("Query pencarian tidak valid", "Invalid search query"),
            ("Gagal konversi ke filter", "Failed to convert to filter"),
            ("Boolean search belum mendukung UTF-16", "Boolean search does not support UTF-16 yet"),
            ("Regex kompleks belum mendukung UTF-16", "Complex regex does not support UTF-16 yet"),
            ("Regex tidak valid", "Invalid regex"),
            ("URL kosong", "URL is empty"),
            ("Teks kosong", "Text is empty"),
            ("URL harus http", "URL must be http"),
            ("File kosong", "Empty file"),
            ("File sumber berubah", "Source file changed"),
            ("Sidecar penanda rusak", "Bookmark sidecar corrupt"),
            ("Versi sidecar penanda beda", "Bookmark sidecar version mismatch"),
            ("Bukan base64 yang valid", "Not valid base64"),
            ("Bukan JSON valid", "Not valid JSON"),
            ("Segmen ", "Segment "),
            ("Akhir blok", "End of block"),
            ("Awal blok", "Start of block"),
            ("Awal transaksi", "Start of transaction"),
            ("Akhir blok tidak ditemukan", "End of block not found"),
            ("Awal checkpoint", "Start of checkpoint"),
            ("Blok SQL baris", "SQL block line"),
            ("Transaksi baris", "Transaction line"),
            ("Checkpoint baris", "Checkpoint line"),
            ("Pilihan melebihi 16 MB", "Selection exceeds 16 MB"),
            ("Hasil dari cache", "Results from cache"),
            ("Lompat ke baris", "Jump to line"),
            ("Pos: baris", "Pos: line"),
            ("Cari: ", "Search: "),
            ("Pilihan melebihi", "Selection exceeds"),
            ("Seleksi disalin", "Selection copied"),
            ("Folder dibuka", "Folder opened"),
            ("Dibuka di aplikasi", "Opened in app"),
            ("Path penuh disalin", "Full path copied"),
            ("File sudah terbuka", "File already open"),
            ("Tutup tab", "Close tab"),
            ("Pengaturan disimpan", "Settings saved"),
        ];
        for (id_pre, en_pre) in PREFIXES {
            if let Some(rest) = msg.strip_prefix(id_pre) {
                return format!("{}{}", en_pre, rest);
            }
        }
        if let Some(out) = match_template(msg) {
            return out;
        }
        msg.to_string()
    }
}

/// Formatted status templates (ID → EN), most-specific first.
/// Used by `tr_status` when neither exact key nor prefix matches, so
/// engine/app-core `format!` messages translate without threading
/// language into the engine. Gaps capture free text (numbers, paths,
/// queries) left-to-right. ORDER MATTERS: longer shapes before their
/// prefixes (locked by test).
const TEMPLATE_PAIRS: &[(&str, &str)] = &[
    (
        "Pilihan {} melebihi batas salin {}. Gunakan “Simpan seleksi ke file…” (Ctrl+S).",
        "Selection {} exceeds the {} copy limit. Use “Save selection to file…” (Ctrl+S).",
    ),
    ("Dari {}: {} ({} entri)", "From {}: {} ({} entries)"),
    ("Dari {}: {}", "From {}: {}"),
    ("Filter: {} baris cocok (+{} baru).", "Filter: {} lines match (+{} new)."),
    ("Filter aktif: {} baris cocok.", "Active filter: {} matching lines."),
    ("Sesi dipulihkan: {} tab{}.", "Session restored: {} tab(s){}."),
    ("Workspace '{}': {} dibuka{}.", "Workspace '{}': {} opened{}."),
    ("Workspace disimpan ke {}.", "Workspace saved to {}."),
    ("Membuka {}.", "Opening {}."),
    ("File tidak ditemukan: {}", "File not found: {}"),
    ("File favorit tak ditemukan: {}", "Favorite file not found: {}"),
    ("File tidak ditemukan, dihapus dari riwayat: {}", "File not found, removed from history: {}"),
    (", {} file hilang, dilewati", ", {} missing files skipped"),
    (", {} file tak ditemukan, dilewati", ", {} files not found, skipped"),
    ("Cakupan {}-{} aktif; ketik query untuk mencari.", "Scope {}-{} active; type a query to search."),
    ("Cakupan: {}-{}", "Scope: {}-{}"),
    ("Set '{}' diekspor ke {}.", "Set '{}' exported to {}."),
    ("Set '{}' diimpor{}.", "Set '{}' imported{}."),
    (", {} aturan salah dilewati", ", {} invalid rules skipped"),
    ("Bukan file: '{}'", "Not a file: '{}'"),
    ("Baris melebihi {} baris.", "Line exceeds {} lines."),
    ("Rentang waktu: {} baris{}.", "Time range: {} lines{}."),
    ("Penanda baris {} diperbarui.", "Bookmark on line {} updated."),
    ("Penanda baris {} dihapus.", "Bookmark on line {} deleted."),
    ("Lompat ke semua tab: {} ok, {} gagal.", "Jump in all tabs: {} ok, {} failed."),
    ("Tiket ({} baris konteks) disimpan ke {}.", "Ticket ({} lines of context) saved to {}."),
    ("Diekspor {} baris ke {}.", "Exported {} lines to {}."),
    ("Disimpan {} baris ke {}.", "Saved {} lines to {}."),
    ("Indeks selesai: {} baris.", "Index finished: {} lines."),
    ("Filter diterapkan: {}", "Filter applied: {}"),
    ("Label {} dihapus.", "Label {} removed."),
    ("Label {}: \"{}\" ({}). Tekan lagi untuk hapus.", "Label {}: \"{}\" ({}). Press again to remove."),
    ("Kunci {}: {}", "Key {}: {}"),
    ("+{} baris baru", "+{} new lines"),
    ("Zip tidak valid: {}", "Invalid zip: {}"),
    ("Tar tidak valid: {}", "Invalid tar: {}"),
    ("Bz2 tidak valid: {}", "Invalid bz2: {}"),
    ("Xz tidak valid: {}", "Invalid xz: {}"),
    ("Zstd tidak valid: {}", "Invalid zstd: {}"),
    ("7z tidak valid: {}", "Invalid 7z: {}"),
    ("Mengekspor {} / {} hasil…", "Exporting {} / {} results…"),
    ("Mengekspor streaming: {} ditulis…", "Streaming export: {} written…"),
    ("Query tidak valid: {}", "Invalid query: {}"),
    ("Penanda baris {} akan dihapus permanen (tak bisa dibatalkan).",
     "Bookmark on line {} will be permanently deleted (cannot be undone)."),
    ("Penanda ditambahkan di baris {}.", "Bookmark added on line {}."),
    ("Tiket disimpan ({} hasil): {}", "Ticket saved ({} results): {}"),
    ("Sampai akhir file — kembali ke awal.", "Reached end of file — wrapped to start."),
    ("Sampai awal file — kembali ke akhir.", "Reached start of file — wrapped to end."),
    ("Gagal membuka Explorer: {}", "Failed to open Explorer: {}"),
    ("Gagal membuka Finder: {}", "Failed to open Finder: {}"),
    ("Gagal membuka folder: {}", "Failed to open folder: {}"),
    ("Gagal membuka aplikasi default: {}", "Failed to open default app: {}"),
    ("Pola parser tidak valid: {}", "Invalid parser pattern: {}"),
    ("Regex parser gagal: {}", "Parser regex failed: {}"),
    ("Grup '{}' tanpa pola.", "Group '{}' has no pattern."),
    ("'{}' kata kunci, bukan kolom.", "'{}' is a keyword, not a column."),
    ("File biner terdeteksi ({} NUL di 8 KB pertama). Hitungan baris tak valid — gunakan Hex Peek.",
     "Binary file detected ({} NULs in first 8 KB). Line counts are invalid — use Hex Peek."),
    ("Muat {} berikutnya", "Load next {}"),
    ("Pindai {} hasil berikutnya (total eksak {} — tanpa batas RAM)",
     "Scan the next {} results ({} exact total — memory-bounded)"),
];

/// Match `msg` against one ID template; on success rebuild the EN
/// template with captures in order. Literals match exactly (anchored).
fn try_template(re: &regex::Regex, en_tpl: &str, msg: &str) -> Option<String> {
    let caps = re.captures(msg)?;
    if caps.len() - 1 != en_tpl.matches("{}").count() {
        return None;
    }
    let mut out = en_tpl.to_string();
    for i in 1..caps.len() {
        out = out.replacen("{}", &caps[i], 1);
    }
    Some(out)
}

fn template_regex(id_tpl: &str) -> regex::Regex {
    let mut pat = String::from("^");
    let mut first = true;
    for part in id_tpl.split("{}") {
        if !first {
            pat.push_str("(.*?)");
        }
        first = false;
        pat.push_str(&regex::escape(part));
    }
    pat.push('$');
    regex::Regex::new(&pat).expect("valid template regex")
}

fn match_template(msg: &str) -> Option<String> {
    for (re, en_tpl) in compiled_templates() {
        if let Some(out) = try_template(re, en_tpl, msg) {
            return Some(out);
        }
    }
    None
}

/// Compiled template table, built once. Without this, every status-bar
/// frame would recompile ~40 regexes for each template miss (notably the
/// multi-second follow-note window) — pure waste for immutable patterns.
fn compiled_templates() -> &'static [(regex::Regex, &'static str)] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        TEMPLATE_PAIRS
            .iter()
            .map(|(id_tpl, en_tpl)| (template_regex(id_tpl), *en_tpl))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Overrides are process-global: tests touching them serialize here.
    static OVR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The data-driven table: every non-comment line is `key<TAB>value`,
    /// keys are unique (case-sensitive), `{}` arity matches, and escapes
    /// round-trip.
    #[test]
    fn en_tsv_is_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for (n, line) in EN_TSV.lines().enumerate() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let (k, v) = line.split_once('\t').unwrap_or_else(|| panic!("line {} has no TAB: {:?}", n + 1, line));
            assert!(!k.is_empty() && !v.is_empty(), "line {}", n + 1);
            assert!(seen.insert(k.to_string()), "duplicate key on line {}: {:?}", n + 1, k);
            assert_eq!(k.matches("{}").count(), v.matches("{}").count(), "arity on line {}: {:?}", n + 1, k);
        }
        assert!(seen.len() > 700);
        assert_eq!(tsv_unescape(r"a\tb\nc\\d"), "a\tb\nc\\d");
        assert_eq!(Lang::En.tr("Simpan Workspace…"), "Save workspace…");
    }

    #[test]
    fn default_is_indonesian() {
        assert_eq!(Lang::default(), Lang::Id);
        assert_eq!(Lang::from_key(""), Lang::Id);
        assert_eq!(Lang::from_key("id"), Lang::Id);
        assert_eq!(Lang::from_key("en"), Lang::En);
        assert_eq!(Lang::from_key("English"), Lang::En);
    }

    #[test]
    fn fallback_returns_source() {
        let en = Lang::En;
        assert_eq!(en.tr("Kalimat tak dikenal XYZ 123"), "Kalimat tak dikenal XYZ 123");
        assert_eq!(Lang::Id.tr("Buka"), "Buka");
    }

    #[test]
    fn locale_override_wins_and_resets() {
        let _g = OVR_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        // Overrides beat BOTH built-in languages, then clear cleanly.
        // NOTE: tests run in parallel in one process — use exotic keys no
        // other test touches, and always clear at the end.
        let mut m = HashMap::new();
        m.insert("Kunci proba XYZ".to_string(), "Probe key XYZ".to_string());
        m.insert("Kosong proba".to_string(), "   ".to_string()); // dropped
        set_locale_overrides(m);
        assert_eq!(locale_override_count(), 1);
        assert_eq!(Lang::Id.tr("Kunci proba XYZ"), "Probe key XYZ");
        assert_eq!(Lang::En.tr("Kunci proba XYZ"), "Probe key XYZ");
        assert_eq!(Lang::En.tr("Buka"), "Open"); // built-in untouched
        clear_locale_overrides();
        assert_eq!(locale_override_count(), 0);
        assert_eq!(Lang::En.tr("Kunci proba XYZ"), "Kunci proba XYZ");
    }

    #[test]
    fn locale_file_roundtrip() {
        let _g = OVR_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nl.json");
        std::fs::write(&p, r#"{"Tutup proba": "Sluiten", "bad": 123}"#).unwrap();
        // Non-object values are rejected, not half-loaded.
        assert!(load_locale_file(&p).is_err());
        assert_eq!(locale_override_count(), 0);
        std::fs::write(&p, r#"{"Tutup proba": "Sluiten"}"#).unwrap();
        assert_eq!(load_locale_file(&p).unwrap(), 1);
        assert_eq!(Lang::Id.tr("Tutup proba"), "Sluiten");
        clear_locale_overrides();
        assert!(load_locale_file(&dir.path().join("hilang.json")).is_err());
    }

    #[test]
    fn core_buttons_translate() {
        let en = Lang::En;
        assert_eq!(en.tr("Buka"), "Open");
        assert_eq!(en.tr("Simpan"), "Save");
        assert_eq!(en.tr("Batal"), "Cancel");
        assert_eq!(en.tr("Tutup"), "Close");
        assert_eq!(en.tr("Hapus"), "Delete");
        assert_eq!(en.tr("Saring"), "Filter");
        assert_eq!(en.tr("Semua"), "All");
        assert_eq!(en.tr("Hasil"), "Results");
        assert_eq!(en.tr("Penanda"), "Bookmarks");
        assert_eq!(en.tr("Gelap"), "Dark");
        assert_eq!(en.tr("Terang"), "Light");
    }

    #[test]
    fn templates_keep_placeholders() {
        let en = Lang::En;
        assert!(en.tr("Membuka {}.").contains("{}"));
        assert!(en.tr("Baris {} / {} · {}%").contains("{}"));
        assert!(en.tr("Pos: baris {} ({}{}%)").contains("{}"));
    }

    #[test]
    fn status_prefix_translation() {
        let en = Lang::En;
        assert_eq!(en.tr_status("Siap"), "Ready");
        assert!(en.tr_status("Membuka c:/a.log.").starts_with("Opening "));
        assert!(en.tr_status("Gagal menulis sesi: x").starts_with("Failed "));
        // Unknown passes through untouched.
        assert_eq!(en.tr_status("XYZ-unik-123"), "XYZ-unik-123");
    }

    #[test]
    fn system_locale_detection() {
        // No other test reads locale env; still save/restore defensively.
        // SAFETY (all `unsafe` env calls in this test): env mutation is
        // test-only. Rust's own env accessors are serialized by std's
        // internal env lock (and SetEnvironmentVariableW is thread-safe on
        // Windows); no FFI code reads these variables concurrently. Edition
        // 2024 marks set_var/remove_var unsafe for exactly that FFI case.
        let keys = ["ASISLOG_LANG", "LANGUAGE", "LC_ALL", "LANG", "LC_MESSAGES"];
        let saved: Vec<(String, Option<String>)> = keys
            .iter()
            .map(|k| (k.to_string(), std::env::var(k).ok()))
            .collect();
        let clear = || {
            for k in keys {
                unsafe { std::env::remove_var(k) };
            }
        };
        clear();
        // Nothing set → historical Indonesian default.
        assert_eq!(Lang::detect_system_lang(), Lang::Id);
        unsafe { std::env::set_var("LANG", "en_US.UTF-8") };
        assert_eq!(Lang::detect_system_lang(), Lang::En);
        unsafe { std::env::set_var("LANG", "id_ID.UTF-8") };
        assert_eq!(Lang::detect_system_lang(), Lang::Id);
        // LANGUAGE priority list: first known wins; C skipped.
        unsafe { std::env::set_var("LANGUAGE", "C:en") };
        unsafe { std::env::remove_var("LANG") };
        assert_eq!(Lang::detect_system_lang(), Lang::En);
        // Unknown locale → English (not an untranslated default).
        unsafe { std::env::set_var("LANG", "de_DE.UTF-8") };
        unsafe { std::env::remove_var("LANGUAGE") };
        assert_eq!(Lang::detect_system_lang(), Lang::En);
        // Explicit override beats everything.
        unsafe { std::env::set_var("ASISLOG_LANG", "id") };
        assert_eq!(Lang::detect_system_lang(), Lang::Id);
        clear();
        for (k, v) in saved {
            if let Some(v) = v {
                unsafe { std::env::set_var(k, v) };
            }
        }
    }

    #[test]
    fn quick_set_and_font_names() {        assert_eq!(Lang::Id.quick_set_name(), "Cepat");
        assert_eq!(Lang::En.quick_set_name(), "Quick");
        // Quick-label rule names round-trip per language.
        assert_eq!(Lang::Id.f2("Kunci {}: {}", 1, "ERROR"), "Kunci 1: ERROR");
        assert_eq!(Lang::En.f2("Kunci {}: {}", 1, "ERROR"), "Key 1: ERROR");
        // Font storage stable, display localized both ways.
        assert_eq!(Lang::En.font_name("Bawaan"), "Default");
        assert_eq!(Lang::Id.font_name("Bawaan"), "Bawaan");
        assert_eq!(Lang::Id.font_name("Default"), "Bawaan");
        assert_eq!(Lang::En.font_name("Consolas"), "Consolas");
    }

    #[test]
    fn template_table_translates_samples() {
        let en = Lang::En;
        assert_eq!(
            en.tr_status("Filter aktif: 1.234 baris cocok."),
            "Active filter: 1.234 matching lines."
        );
        assert_eq!(
            en.tr_status("Filter: 5 baris cocok (+3 baru)."),
            "Filter: 5 lines match (+3 new)."
        );
        assert_eq!(
            en.tr_status("Dari zip: catalina.out (3 entri)"),
            "From zip: catalina.out (3 entries)"
        );
        assert_eq!(en.tr_status("Dari gzip: /tmp/a.log"), "From gzip: /tmp/a.log");
        assert_eq!(en.tr_status("Sesi dipulihkan: 2 tab."), "Session restored: 2 tab(s).");
        assert_eq!(
            en.tr_status("Rentang waktu: 5.000 baris (dibatasi 2 jt)."),
            "Time range: 5.000 lines (dibatasi 2 jt)."
        );
        assert_eq!(en.tr_status("+128 baris baru"), "+128 new lines");
        assert_eq!(en.tr_status("Zip kosong."), "Empty zip.");
        assert_eq!(en.tr_status("Memfilter…"), "Filtering…");
        // ID mode is identity, even for templates.
        assert_eq!(Lang::Id.tr_status("Filter aktif: 1.234 baris cocok."), "Filter aktif: 1.234 baris cocok.");
    }

    #[test]
    fn template_table_first_match_wins_in_order() {        // Lock pair ordering: every template must resolve via ITSELF,
        // never shadowed by an earlier pair (e.g. 3-slot "Dari … entri"
        // must win over 2-slot "Dari …"). Arity ID==EN is enforced too.
        for (idx, (id_tpl, en_tpl)) in TEMPLATE_PAIRS.iter().enumerate() {
            assert_eq!(
                id_tpl.matches("{}").count(),
                en_tpl.matches("{}").count(),
                "arity drift in pair {}: {:?}",
                idx,
                id_tpl
            );
            let got = match_template(id_tpl)
                .unwrap_or_else(|| panic!("pair {} cannot match itself: {:?}", idx, id_tpl));
            assert_eq!(got, *en_tpl, "pair {} self-match", idx);
        }
        // Explicit shadowing probes for the risky overlaps.
        assert_eq!(
            match_template("Dari zip: catalina.out (3 entri)").as_deref(),
            Some("From zip: catalina.out (3 entries)")
        );
        assert_eq!(
            match_template("Dari gzip: /tmp/a.log").as_deref(),
            Some("From gzip: /tmp/a.log")
        );
        assert_eq!(
            match_template("Filter: 5 baris cocok (+3 baru).").as_deref(),
            Some("Filter: 5 lines match (+3 new).")
        );
    }

    #[test]
    fn template_cache_covers_all_pairs_and_is_stable() {
        // The compiled table must mirror TEMPLATE_PAIRS exactly, and
        // repeated translation must be deterministic (cache reuse, no
        // recompilation side effects).
        assert_eq!(compiled_templates().len(), TEMPLATE_PAIRS.len());
        let en = Lang::En;
        for _ in 0..3 {
            assert_eq!(
                en.tr_status("Dari zip: catalina.out (3 entri)"),
                "From zip: catalina.out (3 entries)"
            );
            assert_eq!(en.tr_status("+128 baris baru"), "+128 new lines");
        }
    }

    #[test]
    fn every_template_wins_end_to_end_via_tr_status() {
        // The real invariant: no PREFIX may shadow a template with a worse
        // partial translation. Substitute every slot with "9" and require
        // the full EN rebuild through the public path.
        let en = Lang::En;
        for (id_tpl, en_tpl) in TEMPLATE_PAIRS {
            let slots = id_tpl.matches("{}").count();
            let mut sample = id_tpl.to_string();
            for _ in 0..slots {
                sample = sample.replacen("{}", "9", 1);
            }
            let mut expect = en_tpl.to_string();
            for _ in 0..slots {
                expect = expect.replacen("{}", "9", 1);
            }
            assert_eq!(en.tr_status(&sample), expect, "shadowed template: {:?}", id_tpl);
        }
    }

    /// Source files whose string literals can surface in the status bar,
    /// dialogs, or other user-visible chrome (via `tr`/`tr_status`/`fN`
    /// at render). `main.rs` is excluded: its CLI branches are bilingual
    /// by construction (ID branch intentionally Indonesian).
    const SURFACE_FILES: &[&str] = &[
        "src/engine/mod.rs",
        "src/engine/archive.rs",
        "src/engine/marks.rs",
        "src/engine/scratch.rs",
        "src/engine/query.rs",
        "src/engine/parser.rs",
        "src/engine/squery.rs",
        "src/engine/merge.rs",
        "src/engine/decode.rs",
        "src/engine/follow.rs",
        "src/store.rs",
        "src/app/actions.rs",
        "src/app/tab/mod.rs",
        "src/app/tab/follow.rs",
        "src/app/tab/jobs.rs",
        "src/app/tab/quickfind.rs",
        "src/app/tab/selection.rs",
        "src/app/jobs_index.rs",
        "src/app/jobs_search/mod.rs",
        "src/app/jobs_search/literal.rs",
        "src/app/jobs_search/fancy.rs",
        "src/app/jobs_search/boolean.rs",
        "src/app/state.rs",
        "src/app/ui.rs",
        "src/app/ui_analyze.rs",
        "src/app/ui_chrome.rs",
        "src/app/ui_dialogs.rs",
        "src/app/ui_highlight.rs",
        "src/app/ui_histogram.rs",
        "src/app/ui_misc.rs",
        "src/app/ui_palette.rs",
        "src/app/ui_panels.rs",
        "src/app/ui_search.rs",
        "src/app/ui_tools.rs",
        "src/app/ui_tools_investigation.rs",
        "src/app/ui_viewport.rs",
        "src/ui/dialogs.rs",
        "src/ui/results.rs",
        "src/ui/status.rs",
    ];

    /// Indonesian markers: any literal containing one of these is assumed
    /// user-visible and must resolve in EN (exact key or prefix).
    const ID_MARKERS: &[&str] = &[
        "Gagal", "Tidak", "Belum", "Berhasil", "Sesi", "Workspace", "Penanda",
        "Filter", "Ekspor", "Disalin", "Disimpan", "Tiket", "Indeks", "Membuka",
        "Mencari", "Memfilter", "Mengindeks", "Mengunduh", "Baris", "Cakupan",
        "Rentang", "Lompat", "Label", "Kunci", "Hasil", "Saring", "Bukan",
        "Segmen", "Sidecar", "Versi", "Ikuti", "LIVE", "Pos:", "Cari:", "File:",
        "Dari ", "Zip", "Tar", "Bz", "Xz", "Zstd", "7z", "Entri", "Direktori",
        "Cap waktu", "Nomor", "Persen", "Masukkan", "Pola", "Pilihan", "Contoh",
        "Arsip", "Aktif", "Mati", "Siap", "Ditemukan", "Dibatasi", "Terbatas",
        "Mode ", "Set ", "Tambah", "Ubah", "Warna", "Nama", "Peka", "Konteks",
        "Histogram", "Agregasi", "Pintasan", "Galat", "URL", "Tempel", "Unduh",
        "Buka", "Cari", "Riwayat", "Preset", "Sorotan", "Hapus", "Batal",
        "Simpan", "Tutup", "Tampil", "Kolom", "Pergi", "Terapkan", "Bersihkan",
        "Saring", "Ganti", "Keluar", "Font", "Bahasa", "Semua", "Logika",
        "Favorit", "Otomatis", "Akhir", "Awal", "Sampai", "dipilih", "memantau",
    ];

    /// Literals that are deliberately NOT translated (with reasons).
    /// Keep this list minimal; every entry is user-visible by design.
    /// NOTE: words identical in EN ("Filter", "LIVE", …) can never pass a
    /// `tr_status(x) != x` check by construction — they are listed here
    /// instead of the dictionary, where they would be dead arms.
    const COVERAGE_ALLOW: &[&str] = &[
        // Ticket export content: stable format across languages so tickets
        // stay greppable/shareable regardless of the author's UI language.
        "## Baris {} {{#{}}}",
        "- Konteks: +-{} baris",
        "- File:",
        "- Hasil:",
        // Identical in English: direct-rendered, never via tr_status.
        "Workspace",
        "LIVE",
        "Filter",
        "Label:",
        "Font: {}",
        "Tab: {}",
        // Self-bilingual palette title: shown as-is, found by typing
        // either "bahasa" or "language" (fuzzy matches both halves).
        "Ganti bahasa / Switch language",
        // Internal temp-dir fragment, never displayed.
        "{}-7z",
    ];

    /// Extract `"..."` string literals from Rust source, skipping comments,
    /// char literals, lifetimes and `#[cfg(test)]` modules (test data is
    /// not user-visible). Byte-safe for multi-byte UTF-8 (`…`, `·`, `±`).
    fn source_literals(src: &str) -> Vec<String> {
        // Cut test modules: first #[cfg(test)] starts non-shipped code.
        let src = match src.find("#[cfg(test)]") {
            Some(i) => &src[..i],
            None => src,
        };
        let b = src.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let c = b[i] as char;
            if c == '/' && i + 1 < b.len() && b[i + 1] == b'/' {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if c == '/' && i + 1 < b.len() && b[i + 1] == b'*' {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            // Byte strings b".." are never UI text: skip entirely
            // (this also keeps magic constants like b"7z\xBC.." out).
            if c == 'b' && i + 1 < b.len() && b[i + 1] == b'"' {
                let mut j = i + 2;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            // Raw strings r".." / r#".."# (may hold UI text with backslashes).
            if c == 'r'
                && i + 1 < b.len()
                && (b[i + 1] == b'"' || b[i + 1] == b'#')
            {
                let mut j = i + 1;
                let mut hashes = 0;
                while j < b.len() && b[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < b.len() && b[j] == b'"' {
                    j += 1;
                    let start = j;
                    if hashes == 0 {
                        while j < b.len() && b[j] != b'"' {
                            if b[j] == b'\\' {
                                j += 1;
                            }
                            j += 1;
                        }
                        out.push(String::from_utf8_lossy(&b[start..j]).into_owned());
                        i = j + 1;
                        continue;
                    } else {
                        let closer: Vec<u8> =
                            std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
                        let mut k = j;
                        let mut found = None;
                        while k + closer.len() <= b.len() {
                            if &b[k..k + closer.len()] == closer.as_slice() {
                                found = Some(k);
                                break;
                            }
                            k += 1;
                        }
                        if let Some(k) = found {
                            out.push(String::from_utf8_lossy(&b[start..k]).into_owned());
                            i = k + closer.len();
                            continue;
                        }
                    }
                }
            }
            if c == '"' {
                let start = i + 1;
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                out.push(String::from_utf8_lossy(&b[start..j]).into_owned());
                i = j + 1;
                continue;
            }
            if c == '\'' {
                // Char literal 'x' / '\n' vs lifetime 'static: only the
                // former is quote-closed within 4 chars.
                let mut j = i + 1;
                if j < b.len() && b[j] == b'\\' {
                    j += 1;
                }
                j += 1; // the char itself
                if j < b.len() && b[j] == b'\'' {
                    i = j + 1; // real char literal, skip
                } else {
                    i += 1; // lifetime or stray quote, ignore
                }
                continue;
            }
            i += 1;
        }
        out
    }

    /// Resolve Rust escape/continuation sequences the way the compiler
    /// does for the compared value: `\`-newline eats the newline AND the
    /// next line's leading whitespace; then `\"`, `\n`, `\t`, `\\`.
    fn unescape(s: &str) -> String {
        let mut t = String::with_capacity(s.len());
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.peek() {
                    Some('\r') | Some('\n') => {
                        if it.peek() == Some(&'\r') {
                            it.next();
                        }
                        if it.peek() == Some(&'\n') {
                            it.next();
                        }
                        while matches!(it.peek(), Some(' ' | '\t')) {
                            it.next();
                        }
                        continue;
                    }
                    _ => t.push(c),
                }
            } else {
                t.push(c);
            }
        }
        t.replace("\\\"", "\"")
            .replace("\\n", "\n")
            .replace("\\t", "\t")
            .replace("\\r", "\r")
            .replace("\\\\", "\\")
    }

    /// Guard: every Indonesian user-surface literal resolves in EN.
    /// Add a dictionary key or a `tr_status` prefix — never extend the
    /// allowlist for chrome/status text.
    #[test]
    fn all_user_surface_templates_covered_in_english() {
        let en = Lang::En;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut misses: Vec<String> = Vec::new();
        for rel in SURFACE_FILES {
            let text = std::fs::read_to_string(root.join(rel))
                .unwrap_or_else(|_| panic!("cannot read {}", rel));
            for lit in source_literals(&text) {
                let lit = unescape(&lit);
                if lit.chars().count() < 4 {
                    continue;
                }
                if !ID_MARKERS.iter().any(|m| lit.contains(m)) {
                    continue;
                }
                if COVERAGE_ALLOW.iter().any(|a| lit.contains(a)) {
                    continue;
                }
                if en.tr_status(&lit) == lit {
                    misses.push(format!("{}: {:?}", rel, lit));
                }
            }
        }
        assert!(
            misses.is_empty(),
            "Indonesian literals without EN coverage (add dict key/prefix):\n{}",
            misses.join("\n")
        );
    }

    /// Guard: every `lang.fN("template", …)` call site passes exactly as
    /// many args as the template (ID and EN) has `{}` slots. A mismatch
    /// would render a raw `{}` to the user instead of failing to compile.
    /// Templates identical in EN live in IDENTITY_TEMPLATES (reviewed).
    #[test]
    fn format_call_templates_match_arity() {
        const IDENTITY_TEMPLATES: &[&str] = &[
            // Pure numbers/symbols: nothing to translate.
            "{}/{} · {}%",
            // Version label: "v" + version + info glyph, identical in EN.
            "v{} · i",
        ];
        let en = Lang::En;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let src_root = root.join("src");
        let mut bad: Vec<String> = Vec::new();
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        let mut stack = vec![src_root];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().map(|x| x == "rs").unwrap_or(false) {
                    files.push(p);
                }
            }
        }
        files.sort();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let text = match text.find("#[cfg(test)]") {
                Some(i) => text[..i].to_string(),
                None => text,
            };
            let b = text.as_bytes();
            let mut i = 0;
            while i + 4 < b.len() {
                if b[i] == b'.'
                    && b[i + 1] == b'f'
                    && b[i + 2].is_ascii_digit()
                    && b[i + 2] >= b'1'
                    && b[i + 2] <= b'4'
                    && b[i + 3] == b'('
                {
                    let n = (b[i + 2] - b'0') as usize;
                    let mut j = i + 4;
                    while j < b.len() && (b[j] == b' ' || b[j] == b'\n' || b[j] == b'\r' || b[j] == b'\t') {
                        j += 1;
                    }
                    if j < b.len() && b[j] == b'"' {
                        // Byte ranges + lossy decode: pushing bytes as chars
                        // would split multi-byte UTF-8 (… · ±).
                        let start = j + 1;
                        j += 1;
                        while j < b.len() && b[j] != b'"' {
                            if b[j] == b'\\' {
                                j += 1;
                            }
                            j += 1;
                        }
                        let tpl = unescape(&String::from_utf8_lossy(&b[start..j]));
                        // Skip i18n's own fN definitions (fn f1/f2/.. match
                        // the same shape but carry no template).
                        let ctx_start = text[..i].rfind("fn f").map(|k| k + 4).unwrap_or(0);
                        let is_def = text[ctx_start..i].trim().is_empty()
                            && text[..i].trim_end().ends_with("fn");
                        if !is_def {
                            let id_count = tpl.matches("{}").count();
                            if id_count != n {
                                bad.push(format!(
                                    "{}: f{} has {} slots: {:?}",
                                    path.strip_prefix(&root).unwrap().display(),
                                    n,
                                    id_count,
                                    tpl
                                ));
                            } else if en.tr(&tpl) == tpl && !IDENTITY_TEMPLATES.contains(&tpl.as_str()) {
                                // No dictionary arm: EN direct-render would
                                // leak Indonesian (fallback is silent).
                                bad.push(format!(
                                    "{}: f{} template has no EN arm: {:?}",
                                    path.strip_prefix(&root).unwrap().display(),
                                    n,
                                    tpl
                                ));
                            } else {
                                let ent = en.tr(&tpl);
                                if ent != tpl && ent.matches("{}").count() != n {
                                    bad.push(format!(
                                        "{}: EN translation arity drift: {:?} -> {:?}",
                                        path.strip_prefix(&root).unwrap().display(),
                                        tpl,
                                        ent
                                    ));
                                }
                            }
                        }
                        i = j + 1;
                        continue;
                    }
                }
                i += 1;
            }
        }
        assert!(
            bad.is_empty(),
            "fN/template arity mismatches (raw {{}} would reach the user):\n{}",
            bad.join("\n")
        );
    }
}
