// English comments: Bookmarks side panel + status bar + results pane (split from app.rs; behavior unchanged).
#![allow(unused_imports)]
// English comments: AsisLog egui app (tabs, shortcuts, background jobs).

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

impl AsisLogApp {
    pub(crate) fn render_panels(&mut self, root: &mut egui::Ui, ctx: &egui::Context, cur_idx: usize) {
        let lang = self.lang;
        // Panel penanda (kiri, bisa diubah lebarnya agar tak menekan viewport)
        if self.tabs[cur_idx].show_bookmarks {
            let dark = self.tema_state.1;
            egui::Panel::left("penanda")
                .resizable(true)
                .default_size(260.0)
                .min_size(180.0)
                .max_size(460.0)
                .show(root, |ui| {
                    ui.heading(lang.tr("Penanda"));
                    ui.label(lang.tr("Ctrl+B tandai - F2 ubah label - Alt+Atas/Bawah pindah"));
                    let tab = &mut self.tabs[cur_idx];
                    ui.add(
                        egui::TextEdit::singleline(&mut tab.mark_query)
                            .id(egui::Id::unique("tandai-saring"))
                            .hint_text(lang.tr("Saring penanda…"))
                            .desired_width(f32::INFINITY),
                    );
                    let q = tab.mark_query.to_lowercase();
                    // Kumpulkan agar pinjam berakhir sebelum aksi.
                    let rows: Vec<(u64, String, BookmarkColor)> = tab
                        .doc
                        .bookmarks
                        .iter()
                        .filter(|b| {
                            q.is_empty()
                                || b.label.to_lowercase().contains(&q)
                                || b.line.to_string().contains(&q)
                        })
                        .map(|b| (b.line, b.label.clone(), b.color))
                        .collect();
                    if rows.is_empty() {
                        ui.label(lang.tr("Belum ada. Klik nomor baris / Ctrl+B untuk menandai."));
                    }
                    let mut jump: Option<u64> = None;
                    let mut rename: Option<(u64, String, BookmarkColor)> = None;
                    let mut delete: Option<u64> = None;
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (ln, label, color) in rows {
                            ui.horizontal(|ui| {
                                let (dot_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(
                                    dot_rect.center(),
                                    4.0,
                                    mark_color(color, dark),
                                );
                                if ui
                                    .button(format!("{} · {}", format_count(ln), label))
                                    .on_hover_text(lang.f1("Lompat ke baris {}", ln))
                                    .clicked()
                                {
                                    jump = Some(ln);
                                }
                                if ui.small_button(lang.tr("Ubah")).on_hover_text(lang.tr("Ubah label (F2)")).clicked()
                                {
                                    rename = Some((ln, label.clone(), color));
                                }
                                if ui.small_button("×").on_hover_text(lang.tr("Hapus")).clicked() {
                                    delete = Some(ln);
                                }
                            });
                        }
                    });
                    if let Some(ln) = jump {
                        self.tabs[cur_idx].nav_to(ln);
                    }
                    if let Some((ln, label, color)) = rename {
                        self.mark_rename.line = ln;
                        self.mark_rename.label = label;
                        self.mark_rename.color = color;
                        self.mark_rename.open = true;
                    }
                    if let Some(ln) = delete {
                        // Hapus via modal konfirmasi (tak langsung).
                        self.confirm = Some(ConfirmAction::DeleteMark(ln));
                    }
                });
        }

        // ---- status bawah: grup ringkas, gulir mendatar bila sempit ----
        // Tinggi mengikuti zoom agar proporsional dengan teks.
        let mut show_results = false;
        let mut reset_size = false;
        // Text size chip: only when font/zoom differs from the defaults,
        // so the way back to 100% is always one click away.
        let size_chip = self.text_size_changed().then(|| (self.text_size_pct(), self.log_font));
        egui::Panel::bottom("status")
            .exact_size((26.0 * self.zoom).round().clamp(22.0, 40.0))
            .show(root, |ui| {
                let tab = &self.tabs[cur_idx];
                egui::ScrollArea::horizontal()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // Keadaan utama (teks berwarna, tanpa glyph simbol).
                            if tab.doc.follow && tab.doc.stick_bottom {
                                ui.colored_label(
                                    egui::Color32::from_rgb(90, 220, 120),
                                    "LIVE",
                                );
                                ui.label(lang.tr("memantau tiap 500 ms"));
                                // Info baris baru yang segar (< 6 detik).
                                if let Some((note, at)) = &tab.follow_note
                                    && at.elapsed() < Duration::from_secs(6) {
                                        ui.label(lang.tr_status(note));
                                    }
                            } else if tab.doc.follow {
                                ui.label(lang.tr("LIVE dijeda - kembali ke akhir untuk melanjutkan"));
                            } else if !tab.doc.index.complete {
                                // floor (bukan round): 100% hanya tepat saat selesai.
                                let pct = (tab.doc.index.progress * 100.0).floor() as u32;
                                ui.label(lang.f2("Mengindeks {}% - {} baris terdeteksi", pct.min(100), format_count(tab.doc.index.total_lines)));
                            } else {
                                ui.label(lang.tr("Siap"));
                            }
                            ui.separator();
                            ui.label(format!("{}: {}", lang.tr("File"), format_size(tab.doc.size)));
                            ui.separator();
                            let lines = if tab.doc.index.complete {
                                lang.f1("{} baris", format_count(tab.doc.index.total_lines))
                            } else {
                                lang.f1("~{} baris", format_count(tab.doc.line_count_estimate()))
                            };
                            ui.label(lines);
                            ui.separator();
                            ui.label(tab.doc.encoding().label());
                            ui.separator();
                            if let Some((pct, pt)) = size_chip {
                                if ui
                                    .button(lang.f2("Teks {}% ({} pt) · Reset 100%", pct, pt as u32))
                                    .on_hover_text(lang.tr("Kembalikan font log ke 14 pt dan zoom ke 100% (Ctrl+0)"))
                                    .clicked()
                                {
                                    reset_size = true;
                                }
                                ui.separator();
                            }
                            let cari = lang.f1("Cari: {} hasil", format_count(tab.doc.hits.len() as u64));
                            if self.results_hidden && !self.split_view {
                                // Panel hidden: this chip brings it back.
                                if ui
                                    .link(format!("{} · {}", cari, lang.tr("tampilkan")))
                                    .on_hover_text(lang.tr("Tampilkan panel hasil (Ctrl+J)"))
                                    .clicked()
                                {
                                    show_results = true;
                                }
                            } else {
                                ui.label(cari);
                            }
                            ui.separator();
                            ui.label(if tab.doc.filter_active {
                                lang.f1("Filter: aktif ({})", format_count(tab.doc.filter_map.len()))
                            } else {
                                lang.tr("Filter: mati").to_string()
                            });
                            if !tab.doc.status.is_empty() {
                                ui.separator();
                                ui.label(lang.tr_status(&tab.doc.status.clone()));
                            }
                        });
                    });
            });

        if show_results {
            self.toggle_results_hidden();
        }
        if reset_size {
            self.reset_text_size(ctx);
        }
        // ---- hasil pencarian: header ramping, collapsible, dual-pane ----
        // Tertutup = tepat 28px (header saja) agar viewport log lega;
        // terbuka = resizable (bawaan 180, 320 dalam mode Bagi).
        // Mode Bagi (dual-pane, paritas klogg): panel selalu terbuka lebar
        // sehingga log + hasil terlihat bersamaan seperti dua jendela klogg.
        let split = self.split_view;
        // Hidden by the user (Ctrl+J / menu / header button): no panel at
        // all, the log gets the full height. Split view always shows it.
        if self.results_hidden && !split {
            return;
        }
        let results_min = self.results_min;
        let show_body = {
            let t = &self.tabs[cur_idx];
            split
                || !results_min
                    && !t.results_collapsed
                    && (!t.search_text.trim().is_empty()
                        || !t.doc.hits.is_empty()
                        || t.doc.search_in_progress
                        || t.doc.search_error.is_some())
        };
        // Nothing to show (no query, no hits, no snapshots, not split):
        // skip the panel entirely instead of an empty "Hasil (0)" header.
        let idle = {
            let t = &self.tabs[cur_idx];
            !split
                && t.search_text.trim().is_empty()
                && t.doc.hits.is_empty()
                && !t.doc.search_in_progress
                && t.doc.search_error.is_none()
                && t.kept.is_empty()
        };
        if idle {
            return;
        }
        // Sized from the window, not fixed pixels: the old 180 px default
        // (320 split) with a 460 px cap could cover half of a laptop screen.
        // Normal: header + 1 action row + ~3 result rows by default (<= 20%
        // of the window), never more than 40% of the
        // window; Bagi (split) up to 55%. Still resizable by dragging.
        let win_h = ctx.content_rect().height().max(300.0);
        let row = self.row_h();
        let mut panel = egui::Panel::bottom("hasil")
            .max_size(if split { win_h * 0.55 } else { win_h * 0.40 });
        if show_body {
            panel = panel
                .resizable(true)
                .default_size(if split { win_h * 0.35 } else { (row * 3.0 + 62.0).min(win_h * 0.20) })
                .min_size(if split { 120.0 } else { 30.0 });
        } else {
            // Header saja; tinggi ikut zoom agar teks tak terpotong.
            panel = panel.exact_size((28.0 * self.zoom).round().clamp(24.0, 44.0));
        }
        let mut hide_now = false;
        let mut min_now: Option<bool> = None;
        panel.show(root, |ui| {
                // Snapshot yang sedang dilihat (None = live). Disalin keluar
                // dulu agar pinjam tab di bawah tidak konflik.
                let kept_view: Option<usize> = self.tabs[cur_idx].kept_view;
                let kept_names: Vec<(String, String)> = self.tabs[cur_idx]
                    .kept
                    .iter()
                    .map(|k| (k.name.clone(), k.query.clone()))
                    .collect();
                let viewing_name: Option<String> =
                    kept_view.and_then(|i| kept_names.get(i).map(|(n, _)| n.clone()));
                ui.horizontal(|ui| {
                    let n = match kept_view {
                        Some(i) => self.tabs[cur_idx].kept.get(i).map(|k| k.hits.len()).unwrap_or(0),
                        None => self.tabs[cur_idx].doc.hits.len(),
                    };
                    match &viewing_name {
                        Some(name) => ui.strong(format!("{} ({})", name, format_count(n as u64))),
                        None => ui.strong(lang.f1("Hasil ({})", format_count(n as u64))),
                    };
                    if kept_view.is_none()
                        && let Some(c) = self.tabs[cur_idx].current_hit
                            && n > 0 {
                                ui.label(lang.f2("dipilih #{}/{}", c + 1, n));
                            }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text(lang.tr("Bersihkan pencarian dan hentikan worker"))
                            .clicked()
                        {
                            self.tabs[cur_idx].clear_search();
                        }
                        // Halaman hasil berikutnya saat terpangkas: satu
                        // halaman per klik, RAM tetap terbatas.
                        {
                            let t = &self.tabs[cur_idx];
                            let show_page = t.doc.search_truncated
                                && !t.doc.search_in_progress
                                && t.kept_view.is_none();
                            if show_page {
                                let cap = crate::engine::search::effective_max_hits() as u64;
                                let remain = t.search_grand_total.saturating_sub(t.doc.hits.len() as u64);
                                let next = remain.min(cap).max(1);
                                let label = lang.f1("Muat {} berikutnya", format_count(next));
                                if ui
                                    .small_button(label)
                                    .on_hover_text(lang.f2(
                                        "Pindai {} hasil berikutnya (total eksak {} — tanpa batas RAM)",
                                        format_count(next),
                                        format_count(t.search_grand_total),
                                    ))
                                    .clicked()
                                {
                                    self.tabs[cur_idx].continue_search_page();
                                }
                            }
                        }
                        if !split
                            && ui
                                .small_button(lang.tr("Sembunyikan"))
                                .on_hover_text(lang.tr("Sembunyikan panel hasil (Ctrl+J)"))
                                .clicked()
                        {
                            hide_now = true;
                        }
                        // Bottom panel: chevron UP = grow it open, DOWN =
                        // shrink to the header. Minimized stays minimized
                        // for later searches (sticky, saved in config).
                        let t = &mut self.tabs[cur_idx];
                        let (icon, tip) = if !show_body && !split {
                            (Icon::ChevronUp, lang.tr("Tampilkan panel hasil"))
                        } else {
                            (Icon::ChevronDown, lang.tr("Ciutkan panel hasil"))
                        };
                        if icon_button(ui, icon, tip).clicked() {
                            if show_body {
                                min_now = Some(true);
                            } else {
                                min_now = Some(false);
                                t.results_collapsed = false;
                            }
                        }
                    });
                });
                // Isi hanya bila dibuka dan relevan (show_body dihitung di atas).
                if !show_body {
                    return;
                }
                // ONE compact action row (was two wrapped rows above the list).
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // konteks hasil terpilih
                    if ui.button(lang.tr("Tampilkan ±20 baris")).clicked() {                        let t = &mut self.tabs[cur_idx];
                        if let Some(c) = t.current_hit
                            && let Some(h) = t.doc.hits.get(c) {
                                let ln = h.line;
                                t.selected_line = ln;
                                // top = ln-20 dalam koordinat view
                                let row = t.view_row_of_line(ln).unwrap_or(0);
                                t.top_row = row.saturating_sub(20);
                                t.record_nav(ln);
                            }
                    }
                    // P1-6: extend-search dari seleksi (klogg parity).
                    if ui
                        .button(lang.tr("+ Seleksi (OR)"))
                        .on_hover_text(lang.tr("Tambah teks terpilih ke query pencarian (Shift+A)"))
                        .clicked()
                    {
                        self.extend_search(0);
                    }
                    if ui
                        .button(lang.tr("- Seleksi"))
                        .on_hover_text(lang.tr("Kecualikan teks terpilih dari pencarian (Shift+E)"))
                        .clicked()
                    {
                        self.extend_search(1);
                    }
                    if ui
                        .button(lang.tr("Salin hasil"))
                        .on_hover_text(lang.tr("Salin semua hasil (maks 16 MB) ke papan klip"))
                        .clicked()
                    {
                        let t = &mut self.tabs[cur_idx];
                        let mut out = String::new();
                        let mut over = false;
                        // Salin per indeks (satu Hit 24 B per iterasi),
                        // bukan clone seluruh vec hasil.
                        for i in 0..t.doc.hits.len() {
                            let h = t.doc.hits[i].clone();
                            let txt = t.doc.get_line_text(h.line).unwrap_or_default();
                            let row = format!("{}: {}\n", h.line, txt);
                            if out.len() + row.len() > crate::engine::COPY_CAP_BYTES {
                                over = true;
                                break;
                            }
                            out.push_str(&row);
                        }
                        if out.is_empty() {
                            t.doc.status = lang.tr("Tidak ada hasil untuk disalin.").to_string();
                        } else {
                            ctx.copy_text(out);
                            t.doc.status = if over {
                                lang.tr(
                                    "Hasil disalin sebagian (16 MB). Gunakan Ekspor untuk sisanya.",
                                ).to_string()
                            } else {
                                lang.tr("Hasil disalin ke papan klip.").to_string()
                            };
                        }
                    }
                    if ui.button(lang.tr("Ekspor hasil…")).clicked() {
                        self.tabs[cur_idx].export_open = true;
                    }
                    ui.separator();
                    // Keep results (paritas klogg): bekukan hasil live menjadi
                    // snapshot bernama; query boleh pindah tanpa kehilangan.
                    // Session-only, maks 5 per tab (lihat MAX_KEPT).
                    let can_keep = !self.tabs[cur_idx].doc.hits.is_empty()
                        && self.tabs[cur_idx].kept.len() < crate::app::tab::MAX_KEPT
                        && kept_view.is_none();
                    if ui
                        .add_enabled(can_keep, egui::Button::new(lang.tr("Simpan hasil")))
                        .on_hover_text(lang.tr("Bekukan hasil ini sebagai snapshot"))
                        .clicked()
                    {
                        let t = &mut self.tabs[cur_idx];
                        let auto = format!(
                            "{} · {}",
                            t.search_text.chars().take(30).collect::<String>(),
                            t.doc.hits.len()
                        );
                        if t.keep_results(auto).is_err() {
                            t.doc.status = lang.tr("Tidak ada hasil untuk disimpan.").to_string();
                        }
                    }
                    if !kept_names.is_empty() || kept_view.is_some() {
                        let cur_label = viewing_name
                            .clone()
                            .unwrap_or_else(|| lang.tr("Live").to_string());
                        egui::ComboBox::from_id_salt("kept_view")
                            .selected_text(cur_label)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(kept_view.is_none(), lang.tr("Live"))
                                    .on_hover_text(lang.tr("Kembali ke hasil live"))
                                    .clicked()
                                {
                                    self.tabs[cur_idx].kept_view = None;
                                }
                                for (i, (name, query)) in kept_names.iter().enumerate() {
                                    if ui.selectable_label(kept_view == Some(i), name).on_hover_text(query).clicked() {
                                        self.tabs[cur_idx].kept_view = Some(i);
                                        self.tabs[cur_idx].results_collapsed = false;
                                    }
                                }
                            });
                        if kept_view.is_some()
                            && ui
                                .small_button("×")
                                .on_hover_text(lang.tr("Hapus snapshot ini"))
                                .clicked()
                        {
                            self.tabs[cur_idx].drop_kept(kept_view.unwrap_or(0));
                        }
                    }
                });
            let total: usize = match kept_view {
                Some(i) => self.tabs[cur_idx].kept.get(i).map(|k| k.hits.len()).unwrap_or(0),
                None => self.tabs[cur_idx].doc.hits.len(),
            };
            let live = kept_view.is_none();
            if total == 0 {
                ui.label(lang.tr("Belum ada hasil. Ketik kata kunci di kolom Cari."));
            } else if split && live {
                // Bagi (klogg-style filtered view): every hit line rendered like
                // the main log (gutter, level/syntax colors, inline matches),
                // two-way synced: click => main view jumps; moving the main
                // selection scrolls this pane to the nearest hit.
                self.render_split_pane(ui, cur_idx, total);
            } else {
                let row_h = self.row_h();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .show_rows(ui, row_h, total, |ui, range| {
                        // Satu baris hasil = satu baris visual (potong, jangan wrap).
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        // Decode preview per row (cached in Doc); Hit disalin
                        // per baris terlihat saja (24 B), bukan seluruh vec.
                        for i in range {
                            // Snapshot dibaca per indeks (tanpa clone seluruh vec).
                            let h = if live {
                                match self.tabs[cur_idx].doc.hits.get(i).cloned() {
                                    Some(h) => h,
                                    None => continue,
                                }
                            } else {
                                let kv = self.tabs[cur_idx].kept_view.unwrap_or(usize::MAX);
                                match self.tabs[cur_idx]
                                    .kept
                                    .get(kv)
                                    .and_then(|k| k.hits.get(i))
                                    .cloned()
                                {
                                    Some(h) => h,
                                    None => continue,
                                }
                            };
                            // Kepala 16 KiB (baris raksasa tak dirender penuh).
                            let (text, total_b, trunc) = self.tabs[cur_idx]
                                .doc
                                .get_line_head(h.line, crate::engine::HEAD_BYTES)
                                .unwrap_or_default();
                            let mut text = text;
                            if trunc {
                                text.push_str(&format!(
                                    " …(+{} B)",
                                    crate::engine::format_count(
                                        total_b.saturating_sub(text.len() as u64)
                                    )
                                ));
                            }
                            let disp = self.tabs[cur_idx].display_cached(h.line, &text);
                            let sel = live && self.tabs[cur_idx].current_hit == Some(i);
                            let label = result_row(i, h.line, &disp);
                            if ui.selectable_label(sel, label).clicked() {
                                if live {
                                    self.tabs[cur_idx].jump_to_hit(i);
                                } else {
                                    // Snapshot beku: lompat langsung, tanpa
                                    // menggeser current_hit milik live.
                                    self.tabs[cur_idx].nav_to(h.line);
                                }
                            }
                        }
                    });
            }
        });
        if hide_now {
            self.toggle_results_hidden();
        }
        if let Some(m) = min_now {
            self.results_min = m;
            self.cfg_dirty = true;
        }
    }

    /// Lower pane of the Bagi (split) mode: the hit lines as a real log view.
    fn render_split_pane(&mut self, ui: &mut egui::Ui, cur_idx: usize, total: usize) {
        let dark = ui.visuals().dark_mode;
        let rules = self.hl_compiled.clone();
        let row_h = self.row_h();
        let pitch = row_h + ui.spacing().item_spacing.y;
        let tab = &mut self.tabs[cur_idx];
        let sel_line = tab.selected_line;
        let digits = tab.doc.hits.last().map(|h| h.line.to_string().len()).unwrap_or(4).max(4);
        let mut sa = egui::ScrollArea::both().id_salt(("split_pane", cur_idx)).auto_shrink([false, false]);
        if tab.split_synced_line != sel_line {
            tab.split_synced_line = sel_line;
            let idx = tab.doc.hits.partition_point(|h| h.line < sel_line).min(total.saturating_sub(1));
            let rows_vis = (ui.available_height() / pitch).max(1.0) as usize;
            sa = sa.vertical_scroll_offset(idx.saturating_sub(rows_vis / 2) as f32 * pitch);
        }
        let mut jump: Option<usize> = None;
        sa.show_rows(ui, row_h, total, |ui, range| {
            ui.style_mut().interaction.selectable_labels = false;
            for i in range {
                let Some(h) = tab.doc.hits.get(i).cloned() else { continue };
                let (text, total_b, trunc) =
                    tab.doc.get_line_head(h.line, crate::engine::HEAD_BYTES).unwrap_or_default();
                let mut text = text;
                if trunc {
                    text.push_str(&format!(
                        " …(+{} B)",
                        crate::engine::format_count(total_b.saturating_sub(text.len() as u64))
                    ));
                }
                let disp = tab.display_cached(h.line, &text);
                let kind = viewer::classify(&disp);
                let bg = if tab.current_hit == Some(i) {
                    viewer::bg_for_current_match_theme(dark)
                } else if h.line == sel_line {
                    viewer::bg_for_selection(dark)
                } else {
                    egui::Color32::TRANSPARENT
                };
                let spans = tab.match_spans(&disp);
                let clicked = egui::Frame::new()
                    .fill(bg)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let g = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("{:>w$}", h.line, w = digits))
                                        .monospace()
                                        .color(viewer::gutter_color(dark)),
                                )
                                .selectable(false)
                                .sense(egui::Sense::click()),
                            );
                            ui.separator();
                            let t = viewer::with_row_matches(spans, || {
                                viewer::render_log_line(ui, &disp, kind, dark, &rules, false, None, None)
                            });
                            g.clicked() || t.clicked()
                        })
                        .inner
                    })
                    .inner;
                if clicked {
                    jump = Some(i);
                }
            }
        });
        if let Some(i) = jump {
            tab.jump_to_hit(i);
            // The click itself must not re-scroll this pane.
            tab.split_synced_line = tab.selected_line;
        }
    }
}
