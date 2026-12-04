// English comments: Analyzer panel — auto-parser + wizard + custom columns,
// SQL-lite query + chart + CSV, multi-log merge timeline + multi-file search.
// All scans are bounded and documented honestly in the UI.

use crate::engine::merge;
use crate::engine::parser::{self, LogParser};
use crate::engine::squery::{self, QueryResult};

use super::AsisLogApp;

/// Result rows per page in the SQL table.
const SQL_PAGE: usize = 200;

/// Ready-made queries (name is translated, query is SQL).
const SQL_SNIPPETS: &[(&str, &str)] = &[
    ("Hitung per level", "SELECT level, COUNT(*) GROUP BY level"),
    (
        "Error per menit",
        "SELECT minute, COUNT(*) AS n\nWHERE level IN ('ERROR', 'FATAL')\nGROUP BY minute ORDER BY minute",
    ),
    (
        "Top 20 pesan error",
        "SELECT msg, COUNT(*) AS n\nWHERE level IN ('ERROR', 'FATAL')\nGROUP BY msg ORDER BY n DESC LIMIT 20",
    ),
    ("Level per jam", "SELECT hour, level, COUNT(*)\nGROUP BY hour, level ORDER BY hour"),
    ("Cari teks (contains)", "SELECT ts, level, msg\nWHERE msg ~ 'timeout'\nLIMIT 500"),
    ("Pola LIKE", "SELECT * WHERE msg LIKE '%Exception%' LIMIT 500"),
    ("Regex", "SELECT ts, msg WHERE msg REGEXP 'user(id)?=\\d+' LIMIT 500"),
    (
        "Statistik durasi (ms)",
        "SELECT COUNT(*), AVG(ms), MIN(ms), MAX(ms), SUM(ms)\nWHERE ms IS NOT EMPTY",
    ),
    (
        "Rentang waktu",
        "SELECT * WHERE ts BETWEEN '2026-01-01 00:00:00' AND '2026-01-01 23:59:59'\nLIMIT 1000",
    ),
    ("Baris terpanjang", "SELECT ts, len, msg ORDER BY len DESC LIMIT 50"),
];

/// Syntax cheat sheet lines (translated via `tr`).
const SQL_HELP: &[&str] = &[
    "SELECT kolom | * | COUNT(*) | COUNT(DISTINCT k) | SUM/AVG/MIN/MAX(k) [AS alias]",
    "WHERE  = != ~ (mengandung) !~ > < >= <= · LIKE '%a_' · IN (a, b) · REGEXP 're'",
    "       IS [NOT] EMPTY · BETWEEN a AND b · AND OR NOT ( )",
    "GROUP BY k1, k2 · HAVING n > 10 · ORDER BY k [DESC], ... · LIMIT n",
    "Kolom bawaan: line file ts date hour minute level msg len (+ kolom parser / JSON / k=v)",
    "Tanpa SELECT = filter WHERE saja · -- komentar · Ctrl+Enter = jalankan · seluruh file dipindai paralel",
];

/// One timeline export input: mapping (None = file gone), encoding, BOM, name.
type TlInput = (Option<std::sync::Arc<memmap2::Mmap>>, crate::engine::decode::Encoding, usize, String);

/// Background multi-search: per-file (hits, truncated) + the tab names.
pub type MsJob = (std::sync::mpsc::Receiver<Result<Vec<(usize, bool)>, String>>, Vec<String>);

/// Background SQL run (whole file, cancellable).
pub struct SqlJob {
    rx: std::sync::mpsc::Receiver<Result<QueryResult, String>>,
    progress: std::sync::Arc<std::sync::atomic::AtomicU64>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    total: u64,
    started: std::time::Instant,
}

#[derive(Clone, Copy)]
enum SqlTok {
    Keyword,
    Function,
    Field,
    Str,
    Number,
    Op,
    Comment,
    Text,
}

fn sql_color(t: SqlTok, dark: bool) -> egui::Color32 {
    use egui::Color32 as C;
    match (t, dark) {
        (SqlTok::Keyword, true) => C::from_rgb(86, 156, 214),
        (SqlTok::Keyword, false) => C::from_rgb(0, 70, 190),
        (SqlTok::Function, true) => C::from_rgb(197, 134, 192),
        (SqlTok::Function, false) => C::from_rgb(130, 40, 150),
        (SqlTok::Field, true) => C::from_rgb(78, 201, 176),
        (SqlTok::Field, false) => C::from_rgb(0, 120, 110),
        (SqlTok::Str, true) => C::from_rgb(206, 145, 120),
        (SqlTok::Str, false) => C::from_rgb(163, 21, 21),
        (SqlTok::Number, true) => C::from_rgb(181, 206, 168),
        (SqlTok::Number, false) => C::from_rgb(9, 134, 88),
        (SqlTok::Op, true) => C::from_rgb(230, 190, 90),
        (SqlTok::Op, false) => C::from_rgb(160, 100, 0),
        (SqlTok::Comment, true) => C::from_rgb(106, 153, 85),
        (SqlTok::Comment, false) => C::from_rgb(0, 128, 0),
        (SqlTok::Text, true) => C::from_rgb(220, 220, 220),
        (SqlTok::Text, false) => C::from_rgb(30, 30, 30),
    }
}

/// Colored layout for the SQL editor (keywords, functions, fields,
/// strings, numbers, operators, `--` comments).
fn sql_layout_job(text: &str, dark: bool, font: egui::FontId) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let push = |job: &mut egui::text::LayoutJob, s: &str, t: SqlTok| {
        job.append(
            s,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: sql_color(t, dark),
                italics: matches!(t, SqlTok::Comment),
                ..Default::default()
            },
        );
    };
    let b = text.as_bytes();
    let mut i = 0usize;
    while i < text.len() {
        let c = b[i];
        let start = i;
        let kind = if c == b'-' && b.get(i + 1) == Some(&b'-') {
            i = text[i..].find('\n').map(|r| i + r).unwrap_or(text.len());
            SqlTok::Comment
        } else if c == b'\'' || c == b'"' {
            i += 1;
            while i < text.len() && b[i] != c {
                i += 1;
            }
            i = (i + 1).min(text.len());
            SqlTok::Str
        } else if c.is_ascii_digit() {
            while i < text.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            SqlTok::Number
        } else if b"=!<>~*(),;".contains(&c) {
            i += 1;
            SqlTok::Op
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < text.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            let w = text[start..i].to_ascii_uppercase();
            if squery::KEYWORDS.contains(&w.as_str()) {
                SqlTok::Keyword
            } else if squery::FUNCTIONS.contains(&w.as_str()) {
                SqlTok::Function
            } else if squery::BUILTIN_FIELDS.contains(&w.to_ascii_lowercase().as_str()) {
                SqlTok::Field
            } else {
                SqlTok::Text
            }
        } else {
            // Whitespace / other (UTF-8 safe: advance one char).
            i += text[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
            SqlTok::Text
        };
        push(&mut job, &text[start..i], kind);
    }
    if text.is_empty() {
        push(&mut job, "", SqlTok::Text);
    }
    job
}

/// Level value color (ERROR red, WARN amber, INFO, DEBUG/TRACE dim).
fn level_color(v: &str, dark: bool) -> egui::Color32 {
    use egui::Color32 as C;
    match v.trim().to_ascii_uppercase().as_str() {
        "ERROR" | "FATAL" | "CRITICAL" | "SEVERE" => C::from_rgb(235, 80, 80),
        "WARN" | "WARNING" => C::from_rgb(230, 170, 40),
        "INFO" => {
            if dark {
                C::from_rgb(110, 190, 250)
            } else {
                C::from_rgb(20, 100, 190)
            }
        }
        "DEBUG" | "TRACE" | "FINE" => C::GRAY,
        _ => {
            if dark {
                C::from_rgb(210, 210, 210)
            } else {
                C::from_rgb(40, 40, 40)
            }
        }
    }
}

/// Horizontal bar chart of a grouped result (first numeric value column),
/// colored per level when the label is a level name. Top 15 rows.
fn sql_chart(ui: &mut egui::Ui, res: &QueryResult, dark: bool) {
    let ncols = res.cols.len();
    let val_col = (0..ncols).find(|&ci| {
        res.rows.iter().take(15).all(|r| r.get(ci).map(|v| v.trim().parse::<f64>().is_ok()).unwrap_or(false))
            && res.cols[ci] != "line"
    });
    let Some(vc) = val_col else { return };
    let rows: Vec<(String, f64)> = res
        .rows
        .iter()
        .take(15)
        .map(|r| {
            let label = r.iter().enumerate().filter(|(i, _)| *i != vc).map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" · ");
            (label, r[vc].trim().parse::<f64>().unwrap_or(0.0))
        })
        .collect();
    let max = rows.iter().map(|r| r.1).fold(0.0f64, f64::max).max(1e-9);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let row_h = 18.0;
    let width = ui.available_width().max(200.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_h * rows.len() as f32), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let label_w = (width * 0.38).min(360.0);
    let num_w = 90.0;
    let bar_max = (width - label_w - num_w - 12.0).max(40.0);
    let accent = if dark { egui::Color32::from_rgb(70, 160, 230) } else { egui::Color32::from_rgb(40, 120, 200) };
    for (i, (label, v)) in rows.iter().enumerate() {
        let y = rect.top() + i as f32 * row_h;
        let mut short: String = label.chars().take(48).collect();
        if label.chars().count() > 48 {
            short.push('…');
        }
        let lc = level_color(label, dark);
        let is_level = lc != level_color("", dark);
        p.text(egui::pos2(rect.left(), y + row_h / 2.0), egui::Align2::LEFT_CENTER, short, font.clone(), ui.visuals().text_color());
        let bw = ((*v / max) as f32 * bar_max).max(1.0);
        let bar = egui::Rect::from_min_size(egui::pos2(rect.left() + label_w, y + 3.0), egui::vec2(bw, row_h - 6.0));
        p.rect_filled(bar, 3.0, if is_level { lc } else { accent });
        p.text(
            egui::pos2(bar.right() + 6.0, y + row_h / 2.0),
            egui::Align2::LEFT_CENTER,
            crate::engine::format_count(*v as u64),
            font.clone(),
            ui.visuals().weak_text_color(),
        );
    }
}

/// Deferred panel actions needing `&mut app` after the egui closure.
enum PanelAct {
    Csv,
    Merge,
}

pub struct AnalyzePanel {
    pub tab: usize,
    pub parsers: Vec<LogParser>,
    pub active_name: Option<String>,
    pub detect_msg: String,
    pub wiz_sample: String,
    pub wiz_pattern: String,
    pub wiz_msg: String,
    pub cols_text: String,
    pub sql_text: String,
    pub sql_history: Vec<String>,
    pub sql_result: Option<QueryResult>,
    pub sql_msg: String,
    pub sql_job: Option<SqlJob>,
    pub sql_help: bool,
    /// Tab index the current result came from (click-to-jump target).
    pub sql_tab: usize,
    /// Table view: (column, descending) sort, text filter, page, and the
    /// cached row order (rebuilt only when result/sort/filter change).
    pub sql_sort: Option<(usize, bool)>,
    pub sql_find: String,
    pub sql_page: usize,
    pub sql_view: Vec<usize>,
    pub sql_gen: u64,
    pub sql_view_gen: u64,
    /// Background export of the merged timeline.
    pub merge_export_job: Option<std::sync::mpsc::Receiver<Result<u64, String>>>,
    pub merge_skew: String,
    pub merge_msg: String,
    pub ms_text: String,
    pub ms_regex: bool,
    pub ms_case: bool,
    pub ms_rows: Vec<(String, usize, bool)>,
    pub ms_msg: String,
    /// Background merge / multi-search jobs.
    pub merge_job: Option<std::sync::mpsc::Receiver<Option<MergeOut>>>,
    pub merge_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Full k-way merged timeline (runs) + its sources and view state.
    pub timeline: Option<crate::engine::timeline::Timeline>,
    pub tl_paths: Vec<std::path::PathBuf>,
    pub tl_names: Vec<String>,
    pub tl_top: u64,
    pub tl_goto: String,
    /// Reference time zone input ("UTC+07:00").
    pub tz_text: String,
    pub ms_job: Option<MsJob>,
}

impl AnalyzePanel {
    /// Like [`AnalyzePanel::new`], applying the persisted reference zone.
    pub fn new_with_tz(
        tz_min: i32,
        parsers: Vec<LogParser>,
        active: Option<String>,
        cols: Vec<String>,
        hist: Vec<String>,
    ) -> Self {
        crate::engine::formats::set_reference_offset(tz_min);
        let mut p = Self::new(parsers, active, cols, hist);
        p.tz_text = crate::engine::formats::offset_label(tz_min);
        p
    }

    pub fn new(
        parsers: Vec<LogParser>,
        active: Option<String>,
        cols: Vec<String>,
        hist: Vec<String>,
    ) -> Self {
        Self {
            tab: 0,
            parsers,
            active_name: active,
            detect_msg: String::new(),
            wiz_sample: String::new(),
            wiz_pattern: "{TS} {LVL} {MSG}".to_string(),
            wiz_msg: String::new(),
            cols_text: cols.join(", "),
            sql_text: "SELECT level, msg WHERE level = ERROR GROUP BY level ORDER BY count DESC LIMIT 20"
                .to_string(),
            sql_history: hist,
            sql_result: None,
            sql_msg: String::new(),
            sql_job: None,
            sql_help: false,
            sql_tab: 0,
            sql_sort: None,
            sql_find: String::new(),
            sql_page: 0,
            sql_view: Vec::new(),
            sql_gen: 0,
            sql_view_gen: u64::MAX,
            merge_export_job: None,
            merge_skew: String::new(),
            merge_msg: String::new(),
            ms_text: String::new(),
            ms_regex: false,
            ms_case: false,
            ms_rows: Vec::new(),
            ms_msg: String::new(),
            merge_job: None,
            merge_cancel: None,
            timeline: None,
            tl_paths: Vec::new(),
            tl_names: Vec::new(),
            tl_top: 0,
            tl_goto: String::new(),
            tz_text: crate::engine::formats::offset_label(crate::engine::formats::reference_offset()),
            ms_job: None,
        }
    }

    pub fn custom_cols(&self) -> Vec<String> {
        self.cols_text
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// Resolve active parser: custom saved first, then builtin, None = auto.
    pub fn active_parser(&self) -> Option<LogParser> {
        let name = self.active_name.as_ref()?;
        if let Some(p) = self.parsers.iter().find(|p| &p.name == name) {
            return Some(p.clone());
        }
        if let Some(p) = parser::builtin_parsers()
            .iter()
            .find(|p| &p.name == name)
        {
            return Some(p.clone());
        }
        None
    }

    pub fn compiled_active(&self) -> Result<Option<regex::Regex>, String> {
        match self.active_parser() {
            Some(p) => Ok(Some(p.compiled()?)),
            None => Ok(None),
        }
    }

    /// Row order for the result table: text filter (any cell, case-
    /// insensitive) then typed column sort. Cached until inputs change.
    fn rebuild_sql_view(&mut self, res: &QueryResult) {
        let f = self.sql_find.to_lowercase();
        let mut v: Vec<usize> = (0..res.rows.len())
            .filter(|&i| f.is_empty() || res.rows[i].iter().any(|c| c.to_lowercase().contains(&f)))
            .collect();
        if let Some((ci, desc)) = self.sql_sort {
            let col = res.cols.get(ci).cloned().unwrap_or_default();
            let mut keyed: Vec<Vec<String>> = v.iter().map(|&i| vec![res.rows[i].get(ci).cloned().unwrap_or_default(), i.to_string()]).collect();
            squery::sort_rows(&mut keyed, &[col, "_i".to_string()], &[(res.cols[ci].clone(), desc)]);
            v = keyed.iter().filter_map(|k| k[1].parse().ok()).collect();
        }
        self.sql_view = v;
        self.sql_view_gen = self.sql_gen;
    }

    fn push_sql_hist(&mut self, q: String) {
        self.sql_history.retain(|h| h != &q);
        self.sql_history.insert(0, q);
        self.sql_history.truncate(30);
    }
}

impl AsisLogApp {
    pub(crate) fn render_analyze(&mut self, ctx: &egui::Context, cur_idx: usize) {
        let lang = self.lang;
        let mut close = false;
        let mut acts: Vec<PanelAct> = Vec::new();
        self.poll_sql_job(ctx);
        self.poll_analyze_jobs(ctx);

        egui::Window::new(lang.tr("Analisis Log (Parser · SQL · Gabung)"))
            .default_width(920.0)
            .default_height(680.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.analyze.tab, 0, lang.tr("Parser"));
                    ui.selectable_value(&mut self.analyze.tab, 1, lang.tr("SQL-lite"));
                    ui.selectable_value(&mut self.analyze.tab, 2, lang.tr("Gabung"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();
                match self.analyze.tab {
                    0 => Self::analyze_parser_ui(self, ui, cur_idx),
                    1 => Self::analyze_sql_ui(self, ui, cur_idx, &mut acts),
                    _ => Self::analyze_merge_ui(self, ui, &mut acts),
                }
            });

        for a in acts {
            match a {
                PanelAct::Csv => {
                    if let Some(res) = self.analyze.sql_result.clone() {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name("asislog-hasil.csv")
                            .save_file()
                        {
                            match squery::export_csv(&p, &res) {
                                Ok(()) => {
                                    self.analyze.sql_msg =
                                        lang.f1("CSV tersimpan: {} baris.", res.rows.len());
                                }
                                Err(e) => self.analyze.sql_msg = lang.tr_status(&e),
                            }
                        }
                    }
                }
                PanelAct::Merge => {
                    if let Some(tl) = self.analyze.timeline.clone() {
                        if let Some(p) = rfd::FileDialog::new().set_file_name("asislog-gabung.txt").save_file() {
                            // Background, streaming (one pass per file).
                            let inputs = self.timeline_inputs();
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let refs: Vec<_> = inputs
                                    .iter()
                                    .map(|(m, e, b, n)| (m.as_deref().map(|m| &m[..]).unwrap_or(&[]), *e, *b, n.clone()))
                                    .collect();
                                let no = std::sync::atomic::AtomicBool::new(false);
                                let _ = tx.send(crate::engine::timeline::export(&tl, &refs, &p, &no));
                            });
                            self.analyze.merge_export_job = Some(rx);
                            self.analyze.merge_msg = lang.tr("Mengekspor gabungan di latar…").to_string();
                        }
                    }
                }
            }
        }
        if close {
            self.analyze_open = false;
        }
    }

    fn analyze_parser_ui(app: &mut AsisLogApp, ui: &mut egui::Ui, cur_idx: usize) {
        let lang = app.lang;
        if ui.button(lang.tr("Deteksi format tab ini")).clicked() {
            let sample: Vec<String> = if cur_idx < app.tabs.len() {
                let tab = &mut app.tabs[cur_idx];
                let total = if tab.doc.index.complete {
                    tab.doc.index.total_lines
                } else {
                    tab.doc.line_count_estimate()
                };
                let step = (total / 200).max(1);
                let mut v = Vec::new();
                let mut ln = 1u64;
                while ln <= total && v.len() < 200 {
                    if let Some(t) = tab.doc.get_line_text(ln) {
                        v.push(t);
                    }
                    ln += step;
                }
                v
            } else {
                Vec::new()
            };
            if sample.is_empty() {
                app.analyze.detect_msg = lang.tr("Tab kosong / belum terindeks.").to_string();
            } else if let Some((fi, pct)) = crate::engine::formats::detect(&sample)
                .filter(|(i, _)| *i == usize::MAX || *i + 1 < crate::engine::formats::FORMATS.len())
            {
                // Format library hit (log4j, Tomcat, Apache/Nginx, syslog, logfmt).
                let name = if fi == usize::MAX { "logfmt" } else { crate::engine::formats::FORMATS[fi].name };
                app.analyze.detect_msg = lang.f3("Terdeteksi: {} ({}% dari {} baris sampel).", name, pct, sample.len());
            } else {
                let (kind, pct, n) = parser::detect_format(&sample);
                let name = match kind {
                    parser::DetectedKind::Json => "JSON",
                    parser::DetectedKind::Sql => "SQL-dump",
                    parser::DetectedKind::Generic => "Generik (cap waktu + level)",
                    parser::DetectedKind::Plain => "Teks polos (tanpa pola dominan)",
                };
                app.analyze.detect_msg =
                    lang.f3("Terdeteksi: {} ({}% dari {} baris sampel).", name, pct, n);
            }
        }
        if !app.analyze.detect_msg.is_empty() {
            ui.label(&app.analyze.detect_msg);
        }
        // Column table: a sortable / filterable grid of the WHOLE file in the
        // detected format's columns (runs through the parallel SQL engine).
        let fmt_idx = if cur_idx < app.tabs.len() { app.tabs[cur_idx].log_format_idx() } else { None };
        ui.horizontal(|ui| {
            let fields: Option<Vec<&str>> = fmt_idx.map(|i| {
                crate::engine::formats::FORMATS[i].fields.iter().copied().filter(|f| *f != "referer" && *f != "agent").collect()
            });
            let tip = match fmt_idx {
                Some(i) => lang.f1("Tabel kolom {} (urut/saring per kolom, klik baris = lompat)", crate::engine::formats::FORMATS[i].name),
                None => lang.tr("Format log tidak dikenali (log4j, Tomcat, Apache/Nginx, syslog)").to_string(),
            };
            if ui.add_enabled(fields.is_some(), egui::Button::new(lang.tr("Tabel kolom seluruh file"))).on_hover_text(tip).clicked() {
                if let Some(f) = fields {
                    app.analyze.sql_text = format!("SELECT {}\nLIMIT 1000000", f.join(", "));
                    app.analyze.tab = 1;
                    Self::run_sql(app, cur_idx);
                }
            }
        });
        // Reference time zone for merge / jump / SQL timestamps.
        ui.horizontal(|ui| {
            ui.label(lang.tr("Zona waktu acuan:"));
            let r = ui.add(egui::TextEdit::singleline(&mut app.analyze.tz_text).desired_width(110.0));
            let apply = ui.small_button(lang.tr("Terapkan")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if apply {
                match crate::engine::formats::parse_offset(&app.analyze.tz_text) {
                    Some(m) => {
                        crate::engine::formats::set_reference_offset(m);
                        app.analyze.tz_text = crate::engine::formats::offset_label(m);
                        app.cfg_dirty = true;
                    }
                    None => app.analyze.tz_text = crate::engine::formats::offset_label(crate::engine::formats::reference_offset()),
                }
            }
        })
        .response
        .on_hover_text(lang.tr("Cap waktu dengan offset (Z, +07:00, Apache +0700) dikonversi ke zona ini; cap waktu tanpa offset dianggap sudah di zona ini. Dipakai Gabung, Ke waktu, dan SQL."));
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(lang.tr("Parser aktif:"));
            let cur_label = app.analyze.active_name.clone().unwrap_or_else(|| {
                lang.tr("Otomatis (JSON → SQL → generik)").to_string()
            });
            egui::ComboBox::from_id_salt("an_parser")
                .selected_text(cur_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            app.analyze.active_name.is_none(),
                            lang.tr("Otomatis (JSON → SQL → generik)"),
                        )
                        .clicked()
                    {
                        app.analyze.active_name = None;
                        app.cfg_dirty = true;
                    }
                    for b in parser::builtin_parsers() {
                        let sel = app.analyze.active_name.as_deref() == Some(&b.name);
                        if ui
                            .selectable_label(
                                sel,
                                format!("{} ▸ {}", lang.tr("Bawaan"), b.name),
                            )
                            .clicked()
                        {
                            app.analyze.active_name = Some(b.name.clone());
                            app.cfg_dirty = true;
                        }
                    }
                    let names: Vec<String> =
                        app.analyze.parsers.iter().map(|p| p.name.clone()).collect();
                    for n in names {
                        let sel = app.analyze.active_name.as_deref() == Some(&n);
                        if ui
                            .selectable_label(
                                sel,
                                format!("{} ▸ {}", lang.tr("Kustom"), n),
                            )
                            .clicked()
                        {
                            app.analyze.active_name = Some(n);
                            app.cfg_dirty = true;
                        }
                    }
                });
        });
        if let Some(p) = app.analyze.active_parser() {
            ui.monospace(&p.pattern);
            ui.weak(lang.f1("Kolom: {}", p.field_names().join(", ")));
        } else {
            ui.weak(lang.tr("Otomatis: tiap baris dicoba JSON → kolom SQL → pola generik; kolom kustom di bawah tetap ditambahkan ke tabel SQL."));
        }
        ui.separator();
        ui.strong(lang.tr("Parser kustom tersimpan:"));
        if app.analyze.parsers.is_empty() {
            ui.weak(lang.tr("Belum ada. Buat lewat wizard di bawah."));
        } else {
            let mut del: Option<usize> = None;
            for (i, p) in app.analyze.parsers.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(&p.name);
                    ui.monospace(&p.pattern);
                    if ui.small_button(lang.tr("Pakai")).clicked() {
                        app.analyze.active_name = Some(p.name.clone());
                        app.cfg_dirty = true;
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text(lang.tr("Hapus parser"))
                        .clicked()
                    {
                        del = Some(i);
                    }
                });
            }
            if let Some(i) = del {
                let gone = app.analyze.parsers.remove(i);
                if app.analyze.active_name.as_deref() == Some(&gone.name) {
                    app.analyze.active_name = None;
                }
                app.cfg_dirty = true;
            }
        }
        ui.separator();
        ui.strong(lang.tr("Wizard parser:"));
        ui.horizontal(|ui| {
            ui.label(lang.tr("Contoh baris:"));
            if ui.small_button(lang.tr("Ambil baris terpilih")).clicked()
                && cur_idx < app.tabs.len()
            {
                let tab = &mut app.tabs[cur_idx];
                let ln = tab.selected_line.max(1);
                app.analyze.wiz_sample = tab.doc.get_line_text(ln).unwrap_or_default();
            }
        });
        ui.text_edit_singleline(&mut app.analyze.wiz_sample);
        ui.label(lang.tr("Pola (regex + (?P<nama>...) atau singkatan {TS} {LVL} {MSG} {kolom} {kolom:regex}):"));
        ui.text_edit_singleline(&mut app.analyze.wiz_pattern);
        ui.weak("Cth: {TS} {LVL} {MSG} · [{ts:.+?}] [{level:.+?}] {MSG}");
        ui.horizontal(|ui| {
            if ui.button(lang.tr("Uji pola")).clicked() {
                let p = LogParser {
                    name: "uji".to_string(),
                    pattern: app.analyze.wiz_pattern.clone(),
                };
                match p.compiled() {
                    Err(e) => app.analyze.wiz_msg = lang.tr_status(&e),
                    Ok(re) => match parser::parse_with(&re, &app.analyze.wiz_sample) {
                        None => {
                            app.analyze.wiz_msg = lang
                                .tr("Pola valid tapi TIDAK cocok dengan contoh.")
                                .to_string()
                        }
                        Some(r) => {
                            let f: Vec<String> = r
                                .fields
                                .iter()
                                .map(|(k, v)| format!("{}={}", k, v))
                                .collect();
                            app.analyze.wiz_msg =
                                lang.f1("Cocok! Kolom: {}", f.join(" · "));
                        }
                    },
                }
            }
            if ui.button(lang.tr("Simpan parser")).clicked() {
                let n = format!("Kustom {}", app.analyze.parsers.len() + 1);
                let p = LogParser {
                    name: n.clone(),
                    pattern: app.analyze.wiz_pattern.clone(),
                };
                match p.validate() {
                    Err(e) => app.analyze.wiz_msg = lang.tr_status(&e),
                    Ok(names) => {
                        app.analyze.parsers.push(p);
                        app.analyze.active_name = Some(n);
                        app.cfg_dirty = true;
                        app.analyze.wiz_msg =
                            lang.f1("Parser tersimpan. Kolom: {}", names.join(", "));
                    }
                }
            }
        });
        if !app.analyze.wiz_msg.is_empty() {
            ui.label(&app.analyze.wiz_msg);
        }
        ui.separator();
        ui.strong(lang.tr("Kolom kustom (tambah ke tabel SQL, pisah koma):"));
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut app.analyze.cols_text);
            if ui.small_button(lang.tr("Simpan")).clicked() {
                app.cfg_dirty = true;
                app.save_config();
            }
        });
        ui.weak(lang.tr("Mis. host, status, session — diambil dari parser/JSON/k=v bila ada, kosong bila tidak."));
    }

    fn analyze_sql_ui(
        app: &mut AsisLogApp,
        ui: &mut egui::Ui,
        cur_idx: usize,
        acts: &mut Vec<PanelAct>,
    ) {
        let lang = app.lang;
        let dark = ui.visuals().dark_mode;
        let running = app.analyze.sql_job.is_some();

        // ---- toolbar: snippets, history, help ----
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("an_sqlsnip")
                .selected_text(lang.tr("Contoh query"))
                .width(160.0)
                .show_ui(ui, |ui| {
                    for (name, q) in SQL_SNIPPETS {
                        if ui.selectable_label(false, lang.tr(name)).on_hover_text(*q).clicked() {
                            app.analyze.sql_text = q.to_string();
                        }
                    }
                });
            if !app.analyze.sql_history.is_empty() {
                let hist = app.analyze.sql_history.clone();
                egui::ComboBox::from_id_salt("an_sqlhist")
                    .selected_text(lang.tr("Riwayat"))
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for h in hist {
                            let short: String = h.chars().take(90).collect();
                            if ui.selectable_label(false, short).on_hover_text(&h).clicked() {
                                app.analyze.sql_text = h;
                            }
                        }
                    });
            }
            ui.toggle_value(&mut app.analyze.sql_help, lang.tr("Bantuan sintaks"));
        });
        if app.analyze.sql_help {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                for l in SQL_HELP {
                    ui.label(egui::RichText::new(lang.tr(l)).small().monospace());
                }
            });
        }

        // ---- field chips (click inserts at the end of the editor) ----
        ui.horizontal_wrapped(|ui| {
            ui.weak(lang.tr("Kolom:"));
            let mut fields: Vec<String> = squery::BUILTIN_FIELDS.iter().map(|s| s.to_string()).collect();
            for c in app.analyze.custom_cols() {
                if !fields.iter().any(|f| f.eq_ignore_ascii_case(&c)) {
                    fields.push(c);
                }
            }
            for f in fields {
                let chip = egui::RichText::new(&f).monospace().small().color(sql_color(SqlTok::Field, dark));
                if ui.small_button(chip).on_hover_text(lang.tr("Klik untuk menyisipkan")).clicked() {
                    let t = &mut app.analyze.sql_text;
                    if !t.is_empty() && !t.ends_with(' ') && !t.ends_with('\n') {
                        t.push(' ');
                    }
                    t.push_str(&f);
                }
            }
        });

        // ---- editor with syntax coloring; Ctrl+Enter runs ----
        let editor_id = egui::Id::unique("an_sql_editor");
        let ctrl_enter = ui.memory(|m| m.has_focus(editor_id))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
            let mut job = sql_layout_job(buf.as_str(), dark, egui::TextStyle::Monospace.resolve(ui.style()));
            job.wrap.max_width = wrap;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        ui.add(
            egui::TextEdit::multiline(&mut app.analyze.sql_text)
                .id(editor_id)
                .code_editor()
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .layouter(&mut layouter),
        );

        let mut run = ctrl_enter && !running;
        ui.horizontal(|ui| {
            if running {
                if ui.button(lang.tr("■ Batal")).clicked() {
                    if let Some(j) = &app.analyze.sql_job {
                        j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            } else if ui
                .button(egui::RichText::new(lang.tr("▶ Jalankan")).strong())
                .on_hover_text(lang.tr("Jalankan di tab aktif (Ctrl+Enter) — seluruh file, paralel"))
                .clicked()
            {
                run = true;
            }
            let has_res = app.analyze.sql_result.is_some();
            if ui.add_enabled(has_res, egui::Button::new(lang.tr("Ekspor CSV"))).clicked() {
                acts.push(PanelAct::Csv);
            }
            if ui
                .add_enabled(has_res, egui::Button::new(lang.tr("Salin tabel")))
                .on_hover_text(lang.tr("Salin hasil (TSV) — tempel ke Excel/Sheets"))
                .clicked()
            {
                if let Some(res) = &app.analyze.sql_result {
                    ui.ctx().copy_text(squery::to_tsv(&res.cols, &res.rows));
                    app.analyze.sql_msg = lang.f1("{} baris disalin ke papan klip.", res.rows.len());
                }
            }
        });
        if run {
            Self::run_sql(app, cur_idx);
        }

        if let Some(j) = &app.analyze.sql_job {
            let done = j.progress.load(std::sync::atomic::Ordering::Relaxed);
            let frac = if j.total > 0 { done as f32 / j.total as f32 } else { 0.0 };
            let secs = j.started.elapsed().as_secs_f32().max(0.001);
            ui.add(egui::ProgressBar::new(frac.clamp(0.0, 1.0)).show_percentage().text(format!(
                "{} / {} · {:.0} MB/s",
                crate::engine::format_size(done),
                crate::engine::format_size(j.total),
                done as f32 / 1_048_576.0 / secs
            )));
        }
        if !app.analyze.sql_msg.is_empty() {
            ui.label(&app.analyze.sql_msg);
        }

        // Render the result by value (taken out, put back): no per-frame clone.
        let Some(res) = app.analyze.sql_result.take() else {
            return;
        };
        ui.separator();
        if res.is_grouped && res.rows.len() > 1 {
            sql_chart(ui, &res, dark);
            ui.separator();
        }

        // ---- result filter + paging ----
        let mut view_dirty = app.analyze.sql_view_gen != app.analyze.sql_gen;
        ui.horizontal(|ui| {
            ui.label(lang.tr("Saring hasil:"));
            let r = ui.add(
                egui::TextEdit::singleline(&mut app.analyze.sql_find)
                    .hint_text(lang.tr("teks di sel mana pun"))
                    .desired_width(220.0),
            );
            if r.changed() {
                view_dirty = true;
                app.analyze.sql_page = 0;
            }
            if !app.analyze.sql_find.is_empty() && ui.small_button("×").clicked() {
                app.analyze.sql_find.clear();
                view_dirty = true;
            }
        });
        if view_dirty {
            app.analyze.rebuild_sql_view(&res);
        }
        let view_len = app.analyze.sql_view.len();
        let pages = view_len.div_ceil(SQL_PAGE).max(1);
        app.analyze.sql_page = app.analyze.sql_page.min(pages - 1);
        ui.horizontal(|ui| {
            ui.strong(lang.f2("{} baris (dari {})", crate::engine::format_count(view_len as u64), crate::engine::format_count(res.rows.len() as u64)));
            if pages > 1 {
                ui.separator();
                if ui.add_enabled(app.analyze.sql_page > 0, egui::Button::new("◀").small()).clicked() {
                    app.analyze.sql_page -= 1;
                }
                ui.label(format!("{} / {}", app.analyze.sql_page + 1, pages));
                if ui.add_enabled(app.analyze.sql_page + 1 < pages, egui::Button::new("▶").small()).clicked() {
                    app.analyze.sql_page += 1;
                }
            }
            if let Some(line_col) = res.line_col() {
                let _ = line_col;
                ui.weak(lang.tr("· klik nomor baris untuk melompat"));
            }
        });

        // ---- table ----
        let line_col = res.line_col();
        let level_col = res.cols.iter().position(|c| c == "level");
        let numeric: Vec<bool> = (0..res.cols.len())
            .map(|ci| {
                let mut seen = 0;
                res.rows.iter().take(50).all(|r| {
                    let v = r.get(ci).map(|s| s.trim()).unwrap_or("");
                    if v.is_empty() {
                        return true;
                    }
                    seen += 1;
                    v.parse::<f64>().is_ok()
                }) && seen > 0
            })
            .collect();
        let mut jump: Option<u64> = None;
        let mut sort_click: Option<usize> = None;
        let start = app.analyze.sql_page * SQL_PAGE;
        let find_lc = app.analyze.sql_find.to_lowercase();
        egui::ScrollArea::both().id_salt("an_sqltable").auto_shrink([false, true]).max_height(340.0).show(ui, |ui| {
            egui::Grid::new("an_sqlgrid").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                for (ci, c) in res.cols.iter().enumerate() {
                    let arrow = match app.analyze.sql_sort {
                        Some((i, true)) if i == ci => " ▼",
                        Some((i, false)) if i == ci => " ▲",
                        _ => "",
                    };
                    let head = egui::RichText::new(format!("{}{}", c, arrow)).strong().color(sql_color(SqlTok::Field, dark));
                    if ui.add(egui::Label::new(head).sense(egui::Sense::click())).on_hover_text(lang.tr("Klik untuk urutkan")).clicked() {
                        sort_click = Some(ci);
                    }
                }
                ui.end_row();
                for &ri in app.analyze.sql_view.iter().skip(start).take(SQL_PAGE) {
                    let Some(r) = res.rows.get(ri) else { continue };
                    for (ci, cell) in r.iter().enumerate() {
                        let mut s: String = cell.chars().take(120).collect();
                        if cell.chars().count() > 120 {
                            s.push('…');
                        }
                        let mut rt = egui::RichText::new(&s).monospace();
                        if Some(ci) == level_col {
                            rt = rt.color(level_color(cell, dark)).strong();
                        } else if Some(ci) == line_col {
                            rt = rt.color(sql_color(SqlTok::Number, dark));
                        }
                        if !find_lc.is_empty() && cell.to_lowercase().contains(&find_lc) {
                            rt = rt.background_color(crate::ui::viewer::match_bg(dark));
                        }
                        let resp = if numeric[ci] {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(rt).sense(egui::Sense::click()))
                            })
                            .inner
                        } else {
                            ui.add(egui::Label::new(rt).sense(egui::Sense::click()))
                        };
                        let resp = if cell.chars().count() > 120 { resp.on_hover_text(cell.as_str()) } else { resp };
                        if Some(ci) == line_col && resp.clicked() {
                            jump = cell.parse().ok();
                        }
                        resp.context_menu(|ui| {
                            if ui.button(lang.tr("Salin sel")).clicked() {
                                ui.ctx().copy_text(cell.clone());
                                ui.close();
                            }
                            if ui.button(lang.tr("Salin baris")).clicked() {
                                ui.ctx().copy_text(r.join("\t"));
                                ui.close();
                            }
                            if let Some(lc) = line_col {
                                if ui.button(lang.tr("Lompat ke baris")).clicked() {
                                    jump = r.get(lc).and_then(|s| s.parse().ok());
                                    ui.close();
                                }
                            }
                        });
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(ci) = sort_click {
            app.analyze.sql_sort = match app.analyze.sql_sort {
                Some((i, false)) if i == ci => Some((ci, true)),
                Some((i, true)) if i == ci => None,
                _ => Some((ci, false)),
            };
            app.analyze.rebuild_sql_view(&res);
        }
        if let Some(ln) = jump {
            let idx = app.analyze.sql_tab.min(app.tabs.len().saturating_sub(1));
            if idx < app.tabs.len() {
                app.current = idx;
                app.tabs[idx].nav_to(ln);
            }
        }
        app.analyze.sql_result = Some(res);
    }

    /// Start the SQL job on the active tab: parse on the UI thread (instant
    /// error feedback), scan in a background thread over the shared mmap.
    fn run_sql(app: &mut AsisLogApp, cur_idx: usize) {
        let lang = app.lang;
        if cur_idx >= app.tabs.len() {
            app.analyze.sql_msg = lang.tr("Tidak ada tab terbuka.").to_string();
            app.analyze.sql_result = None;
            return;
        }
        let q = match squery::parse_query(&app.analyze.sql_text) {
            Ok(q) => q,
            Err(e) => {
                app.analyze.sql_msg = lang.tr_status(&e);
                return;
            }
        };
        let custom = match app.analyze.compiled_active() {
            Ok(c) => c,
            Err(e) => {
                app.analyze.sql_msg = lang.tr_status(&e);
                return;
            }
        };
        let cols = app.analyze.custom_cols();
        let tab = &app.tabs[cur_idx];
        let Some(mm) = tab.doc.mmap_arc() else {
            app.analyze.sql_msg = lang.tr("File kosong.").to_string();
            app.analyze.sql_result = None;
            return;
        };
        let enc = tab.doc.encoding();
        let bom = tab.doc.bom_len;
        let file = tab.doc.file_name.clone();
        let total = mm.len() as u64;
        let progress = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let progress = progress.clone();
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let opts = squery::RunOpts {
                    custom: custom.as_ref(),
                    extra_cols: &cols,
                    file: &file,
                    encoding: enc,
                    bom_len: bom,
                };
                let r = squery::run_parallel(&mm, &q, &opts, &progress, &cancel);
                let _ = tx.send(r);
            });
        }
        app.analyze.sql_job = Some(SqlJob {
            rx,
            progress,
            cancel,
            total,
            started: std::time::Instant::now(),
        });
        app.analyze.sql_tab = cur_idx;
        app.analyze.sql_msg = lang.tr("Menjalankan query…").to_string();
        let hist_q = app.analyze.sql_text.clone();
        app.analyze.push_sql_hist(hist_q);
        app.cfg_dirty = true;
    }

    /// Collect a finished SQL job (called every frame while the panel shows).
    pub(crate) fn poll_sql_job(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(job) = &self.analyze.sql_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Ok(res)) => {
                let mut note = lang.f4(
                    "{} baris dipindai · {} cocok · {} · {}",
                    crate::engine::format_count(res.scanned),
                    crate::engine::format_count(res.matched),
                    crate::engine::format_size(res.bytes),
                    format!("{:.2} dtk", res.elapsed_ms as f64 / 1000.0),
                );
                if res.is_grouped {
                    note.push_str(&lang.f1(" · {} grup", crate::engine::format_count(res.groups)));
                }
                if res.truncated_groups {
                    note.push_str(&format!(" ({})", lang.tr("grup dibatasi 200 rb")));
                }
                if res.truncated_rows {
                    note.push_str(&format!(" ({})", lang.tr("baris dipangkas LIMIT")));
                }
                self.analyze.sql_msg = note;
                self.analyze.sql_result = Some(res);
                self.analyze.sql_gen += 1;
                self.analyze.sql_sort = None;
                self.analyze.sql_page = 0;
                self.analyze.sql_job = None;
            }
            Ok(Err(e)) => {
                self.analyze.sql_msg = lang.tr_status(&e);
                self.analyze.sql_job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.analyze.sql_msg = lang.tr("Query berhenti tak terduga.").to_string();
                self.analyze.sql_job = None;
            }
        }
    }

    fn analyze_merge_ui(app: &mut AsisLogApp, ui: &mut egui::Ui, acts: &mut Vec<PanelAct>) {
        let lang = app.lang;
        let dark = ui.visuals().dark_mode;
        ui.label(lang.tr("Gabung semua tab jadi 1 timeline urut cap waktu (milidetik) — SELURUH baris tiap file, tanpa batas; baris tanpa cap waktu (stack trace, SQL terlipat) ikut baris induknya. Klik baris untuk lompat ke tab-nya."));
        let running = app.analyze.merge_job.is_some();
        ui.horizontal(|ui| {
            if ui.add_enabled(!running, egui::Button::new(lang.tr("Bangun timeline semua tab"))).clicked() {
                Self::build_merge(app);
            }
            if running {
                ui.spinner();
                if ui.small_button(lang.tr("■ Batal")).clicked() {
                    if let Some(c) = &app.analyze.merge_cancel {
                        c.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
            if ui
                .add_enabled(app.analyze.timeline.is_some() && !running, egui::Button::new(lang.tr("Ekspor gabungan")))
                .clicked()
            {
                acts.push(PanelAct::Merge);
            }
        });
        if !app.analyze.merge_msg.is_empty() {
            ui.label(&app.analyze.merge_msg);
        }
        if !app.analyze.merge_skew.is_empty() {
            egui::CollapsingHeader::new(lang.tr("Cakupan & skew waktu:")).default_open(false).show(ui, |ui| {
                ui.monospace(&app.analyze.merge_skew);
            });
        }
        let Some(tl) = app.analyze.timeline.take() else {
            Self::analyze_multisearch_ui(app, ui);
            return;
        };
        ui.separator();
        // Navigation: time jump + position slider (u64 rows, no f32 limit).
        let mut jump_ts: Option<i64> = None;
        ui.horizontal(|ui| {
            ui.strong(lang.f1("Timeline ({} baris):", crate::engine::format_count(tl.total)));
            ui.label(lang.tr("Ke waktu:"));
            let r = ui.add(
                egui::TextEdit::singleline(&mut app.analyze.tl_goto)
                    .hint_text("2026-10-15 13:00:00")
                    .desired_width(170.0),
            );
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.small_button("→").clicked() {
                jump_ts = crate::engine::timeline::ts_ms(app.analyze.tl_goto.trim().as_bytes(), crate::engine::decode::Encoding::Utf8);
                if jump_ts.is_none() {
                    app.analyze.merge_msg = lang.tr("Waktu tidak valid. Contoh: 2026-08-24 13:00:00").to_string();
                }
            }
        });
        if let Some(t) = jump_ts {
            app.analyze.tl_top = tl.row_at_ts(t).min(tl.total.saturating_sub(1));
        }
        let rows_vis = 18u64;
        let max_top = tl.total.saturating_sub(rows_vis);
        app.analyze.tl_top = app.analyze.tl_top.min(max_top);
        ui.add(
            egui::Slider::new(&mut app.analyze.tl_top, 0..=max_top.max(1))
                .show_value(true)
                .text(lang.tr("baris")),
        );
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        let (area, resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h * rows_vis as f32), egui::Sense::hover());
        if resp.hovered() {
            let dy = ui.input(|i| crate::ui::raw_wheel(i).y);
            if dy != 0.0 {
                let step = ((dy.abs() / row_h).ceil() as u64).max(1);
                app.analyze.tl_top = if dy < 0.0 {
                    (app.analyze.tl_top + step).min(max_top)
                } else {
                    app.analyze.tl_top.saturating_sub(step)
                };
            }
        }
        let palette = [
            egui::Color32::from_rgb(86, 156, 214),
            egui::Color32::from_rgb(206, 145, 120),
            egui::Color32::from_rgb(78, 201, 176),
            egui::Color32::from_rgb(197, 134, 192),
            egui::Color32::from_rgb(220, 200, 90),
            egui::Color32::from_rgb(240, 120, 120),
        ];
        let mut nav: Option<(usize, u64)> = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        child.set_clip_rect(area);
        child.style_mut().interaction.selectable_labels = false;
        let fname_w = 18usize;
        for k in 0..rows_vis {
            let row = app.analyze.tl_top + k;
            let Some((fi, line)) = tl.locate(row) else { break };
            let path = app.analyze.tl_paths.get(fi as usize).cloned().unwrap_or_default();
            let name = app.analyze.tl_names.get(fi as usize).cloned().unwrap_or_default();
            let tab_idx = app.tabs.iter().position(|t| t.doc.path == path);
            let text = match tab_idx {
                Some(i) => app.tabs[i]
                    .doc
                    .get_line_head(line, 400)
                    .map(|(t, _, _)| t)
                    .unwrap_or_else(|| String::from("…")),
                None => lang.tr("(tab sudah ditutup)").to_string(),
            };
            let ts = tl.ts_of_row(row).map(crate::engine::timeline::fmt_ms).unwrap_or_default();
            let color = palette[fi as usize % palette.len()];
            let short: String = name.chars().take(fname_w).collect();
            let kind = crate::ui::viewer::classify(&text);
            let resp = child
                .horizontal(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(format!("{:<w$}", short, w = fname_w)).monospace().color(color)));
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!("{:>9}", line)).monospace().color(crate::ui::viewer::gutter_color(dark)),
                    ));
                    ui.add(egui::Label::new(egui::RichText::new(&ts).monospace().weak()));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text.chars().take(300).collect::<String>())
                                .monospace()
                                .color(crate::ui::viewer::color_for_theme(kind, dark)),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    )
                })
                .inner;
            if resp.clicked() {
                if let Some(i) = tab_idx {
                    nav = Some((i, line));
                }
            }
            resp.on_hover_text(lang.tr("Klik: lompat ke baris ini di tab-nya"));
        }
        if let Some((i, line)) = nav {
            app.current = i;
            app.tabs[i].nav_to(line);
        }
        app.analyze.timeline = Some(tl);
        Self::analyze_multisearch_ui(app, ui);
    }

    fn analyze_multisearch_ui(app: &mut AsisLogApp, ui: &mut egui::Ui) {
        let lang = app.lang;
        ui.separator();
        ui.strong(lang.tr("Cari di semua tab:"));
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut app.analyze.ms_text);
            ui.checkbox(&mut app.analyze.ms_regex, lang.tr("Regex"));
            ui.checkbox(&mut app.analyze.ms_case, lang.tr("Aa"));
            if ui.button(lang.tr("Cari semua")).clicked() {
                Self::run_multisearch(app);
            }
        });
        if !app.analyze.ms_msg.is_empty() {
            ui.label(&app.analyze.ms_msg);
        }
        if !app.analyze.ms_rows.is_empty() {
            let rows = app.analyze.ms_rows.clone();
            egui::Grid::new("an_msgrid").striped(true).show(ui, |ui| {
                ui.strong(lang.tr("File"));
                ui.strong(lang.tr("Hasil"));
                ui.strong("");
                ui.end_row();
                for (f, n, trunc) in rows.iter() {
                    ui.label(f);
                    ui.label(format!(
                        "{}{}",
                        crate::engine::format_count(*n as u64),
                        if *trunc { "+" } else { "" }
                    ));
                    if ui.small_button(lang.tr("Buka")).clicked() {
                        let q = app.analyze.ms_text.clone();
                        let rx = app.analyze.ms_regex;
                        let cs = app.analyze.ms_case;
                        if let Some(idx) = app.tabs.iter().position(|t| t.doc.file_name == *f)
                        {
                            app.current = idx;
                            let t = &mut app.tabs[idx];
                            t.search_text = q;
                            t.regex_on = rx;
                            t.case_sensitive = cs;
                            let hist = &mut app.history;
                            t.start_search(hist);
                        }
                    }
                    ui.end_row();
                }
            });
            ui.weak(lang.tr("'+' = dipangkas 50 rb/file; buka tab untuk pindaian penuh + panel hasil."));
        }
    }

    /// Build the merged timeline in a background thread (shared mappings,
    /// files scanned in parallel). The UI stays responsive meanwhile.
    fn build_merge(app: &mut AsisLogApp) {
        let lang = app.lang;
        if app.tabs.is_empty() {
            app.analyze.merge_msg = lang.tr("Tidak ada tab terbuka.").to_string();
            return;
        }
        let mut paths = Vec::new();
        let mut names = Vec::new();
        let mut inputs = Vec::new();
        for t in &app.tabs {
            if let Some(m) = t.doc.mmap_arc() {
                paths.push(t.doc.path.clone());
                names.push(t.doc.file_name.clone());
                inputs.push((m, t.doc.encoding(), t.doc.bom_len, t.doc.file_name.clone()));
            }
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                let refs: Vec<_> = inputs.iter().map(|(m, e, b, n)| (&m[..], *e, *b, n.clone())).collect();
                let out = crate::engine::timeline::build(&refs, &cancel).map(|tl| {
                    let skew = merge::skew_report(&tl.sources);
                    MergeOut { timeline: tl, skew, paths, names, secs: t0.elapsed().as_secs_f32() }
                });
                let _ = tx.send(out);
            });
        }
        app.analyze.merge_job = Some(rx);
        app.analyze.merge_cancel = Some(cancel);
        app.analyze.merge_msg = lang.tr("Membangun timeline di latar…").to_string();
    }

    /// Mappings for the files of the current timeline (open tabs first,
    /// else a fresh read-only mapping by path).
    fn timeline_inputs(&self) -> Vec<TlInput> {
        let mut out = Vec::new();
        for (i, p) in self.analyze.tl_paths.iter().enumerate() {
            let name = self.analyze.tl_names.get(i).cloned().unwrap_or_default();
            if let Some(t) = self.tabs.iter().find(|t| &t.doc.path == p) {
                if let Some(m) = t.doc.mmap_arc() {
                    out.push((Some(m), t.doc.encoding(), t.doc.bom_len, name));
                    continue;
                }
            }
            match crate::engine::mmap::open_mmap(p) {
                Ok(m) => {
                    let (enc, bom) = crate::engine::decode::detect_encoding(&m[..m.len().min(64 * 1024)]);
                    out.push((Some(std::sync::Arc::new(m)), enc, bom, name));
                }
                // Keep file indices aligned: a missing file exports nothing.
                Err(_) => out.push((None, crate::engine::decode::Encoding::Utf8, 0, name)),
            }
        }
        out
    }

    /// Multi-file search in a background thread over shared mappings.
    fn run_multisearch(app: &mut AsisLogApp) {
        let lang = app.lang;
        if app.analyze.ms_text.is_empty() {
            app.analyze.ms_msg = lang.tr("Isi dulu pola pencarian.").to_string();
            return;
        }
        let names: Vec<String> = app.tabs.iter().map(|t| t.doc.file_name.clone()).collect();
        let maps: Vec<_> = app.tabs.iter().map(|t| t.doc.mmap_arc()).collect();
        let (pat, rx_on, cs) = (app.analyze.ms_text.clone(), app.analyze.ms_regex, app.analyze.ms_case);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let datas: Vec<&[u8]> = maps.iter().map(|m| m.as_deref().map(|m| &m[..]).unwrap_or(&[])).collect();
            let _ = tx.send(merge::search_all_bytes(&datas, &pat, rx_on, cs, 50_000));
        });
        app.analyze.ms_job = Some((rx, names));
        app.analyze.ms_msg = lang.tr("Mencari di semua tab (latar)…").to_string();
    }

    /// Collect finished merge / multi-search jobs.
    pub(crate) fn poll_analyze_jobs(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        if let Some(rx) = &self.analyze.merge_job {
            match rx.try_recv() {
                Ok(Some(out)) => {
                    self.analyze.merge_skew = out.skew;
                    self.analyze.merge_msg = lang.f4(
                        "Timeline: {} baris dari {} file · {} run · {} dtk.",
                        crate::engine::format_count(out.timeline.total),
                        out.names.len(),
                        crate::engine::format_count(out.timeline.runs.len() as u64),
                        format!("{:.2}", out.secs),
                    );
                    self.analyze.timeline = Some(out.timeline);
                    self.analyze.tl_paths = out.paths;
                    self.analyze.tl_names = out.names;
                    self.analyze.tl_top = 0;
                    self.analyze.merge_job = None;
                    self.analyze.merge_cancel = None;
                }
                Ok(None) => {
                    self.analyze.merge_msg = lang.tr("Dibatalkan.").to_string();
                    self.analyze.merge_job = None;
                    self.analyze.merge_cancel = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(_) => self.analyze.merge_job = None,
            }
        }
        if let Some(rx) = &self.analyze.merge_export_job {
            match rx.try_recv() {
                Ok(r) => {
                    self.analyze.merge_msg = match r {
                        Ok(n) => lang.f1("Gabungan tersimpan: {} baris.", crate::engine::format_count(n)),
                        Err(e) => lang.tr_status(&e),
                    };
                    self.analyze.merge_export_job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(150)),
                Err(_) => self.analyze.merge_export_job = None,
            }
        }
        if let Some((rx, _)) = &self.analyze.ms_job {
            match rx.try_recv() {
                Ok(r) => {
                    let names = self.analyze.ms_job.take().map(|(_, n)| n).unwrap_or_default();
                    match r {
                        Err(e) => {
                            self.analyze.ms_msg = lang.tr_status(&e);
                            self.analyze.ms_rows.clear();
                        }
                        Ok(counts) => {
                            let total: usize = counts.iter().map(|(n, _)| n).sum();
                            self.analyze.ms_rows = names.into_iter().zip(counts).map(|(f, (n, t))| (f, n, t)).collect();
                            self.analyze.ms_msg = lang.f2(
                                "Total {} hasil di {} file.",
                                crate::engine::format_count(total as u64),
                                self.analyze.ms_rows.len(),
                            );
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(_) => self.analyze.ms_job = None,
            }
        }
    }
}

/// Result of a background merge.
pub struct MergeOut {
    timeline: crate::engine::timeline::Timeline,
    skew: String,
    paths: Vec<std::path::PathBuf>,
    names: Vec<String>,
    secs: f32,
}
