// English comments: Frame preamble: poll background jobs (split from app.rs; behavior unchanged).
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
use crate::ui::icons as logo_icons;
use super::*;

impl AsisLogApp {
    /// Input-driven work: drag & drop and keyboard shortcuts. Runs in
    /// `App::ui` only — while the window is hidden eframe 0.38 replays the
    /// LAST shown frame's input to `App::logic`, which would re-fire them.
    pub(crate) fn poll_input(&mut self, ctx: &egui::Context) {
        // Drag-drop
        let dropped: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.clone())
            .into_iter()
            // egui 0.38: DroppedFile is a trait object; native paths are
            // absolute, an empty path means "no file system path".
            .map(|f| f.path().to_path_buf())
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        for p in dropped {
            self.open_file(p);
        }

        self.handle_shortcuts(ctx);
    }

    /// Background work (worker channels, follow/tail, debounce, session
    /// flush, downloads, IPC, update check). Runs in `App::logic`, so it
    /// keeps going while the window is minimized or fully covered
    /// (eframe 0.38 then skips `App::ui` entirely).
    pub(crate) fn poll_background(&mut self, ctx: &egui::Context) {
        // Terapkan tema pilihan (hanya saat berubah agar hemat).
        // `Sistem` dibaca dari OS tiap frame sehingga mengikuti perubahan OS.
        let (vis, dark_now) = self.tema.resolve(ctx);
        if (self.tema, dark_now) != self.tema_state {
            ctx.set_visuals(vis);
            self.tema_state = (self.tema, dark_now);
        }
        // Bangun ulang cache sorotan bila aturan berubah.
        if self.hl_dirty {
            self.rebuild_highlights();
        }

        // Poll background per tab (sebelum pinjam mut untuk UI)
        // History dipinjam terpisah (field lain) agar start_search bisa mencatat.
        let history = &mut self.history;
        let mut session_touched = false;
        let follow_ms = self.follow_ms;
        for t in self.tabs.iter_mut() {
            t.follow_ms = follow_ms;
            t.poll_channels();
            t.poll_follow();
            // Penanda berubah -> tulis sidecar (best effort).
            if t.marks_dirty {
                if let Err(e) = crate::engine::marks::save(&t.doc.path, &t.doc.bookmarks) {
                    t.doc.status = e;
                }
                t.marks_dirty = false;
            }
            // debounce pencarian 150 ms
            if let Some(at) = t.debounce_at
                && Instant::now() >= at {
                    t.start_search(history);
                    session_touched = true;
                }
            // Posisi gulir berubah -> sesi perlu disimpan ulang (debounce).
            if t.top_row != t.saved_top {
                t.saved_top = t.top_row;
                session_touched = true;
            }
        }
        if session_touched {
            self.session_dirty = true;
        }
        // Flush sesi (debounce 10 dtk) + config kotor.
        if self.session_dirty && self.last_session_save.elapsed() > Duration::from_secs(10) {
            self.save_session();
        }
        if self.cfg_dirty {
            self.save_config();
        }
        // Unduhan URL selesai? Kumpulkan dulu agar tak pinjam saat open_file.
        let dl_done: Vec<DlMsg> = if let Some(rx) = &self.dl_rx {
            rx.try_iter().collect()
        } else {
            Vec::new()
        };
        if !dl_done.is_empty() {
            self.dl_rx = None;
            for m in dl_done {
                match m {
                    DlMsg::Done(p) => self.open_file(p),
                    DlMsg::Failed(e) => self.global_status = e,
                }
            }
        }
        // P1-10: file path dari instance kedua (single-instance IPC).
        if let Some(rx) = &self.ipc_rx {
            let incoming: Vec<PathBuf> = rx.try_iter().collect();
            if !incoming.is_empty() {
                for p in incoming {
                    self.open_file(p);
                }
            }
        }
        // P1-7: event watch native -> poll follow segera (fallback polling
        // tetap jalan bila event terlewat). Cocokkan per tab agar file lain
        // tak ikut bangun.
        let watch_events: Vec<PathBuf> = if let Some(rx) = &self.watch_rx {
            rx.try_iter().collect()
        } else {
            Vec::new()
        };
        if !watch_events.is_empty() {
            let mut need_repaint = false;
            for t in self.tabs.iter_mut() {
                if !t.doc.follow {
                    continue;
                }
                let hit = watch_events
                    .iter()
                    .any(|ev| crate::engine::watch::watch_matches(&t.doc.path, ev));
                if hit {
                    // Paksa poll_follow pada iterasi di bawah (lewati throttle).
                    t.last_follow_poll =
                        Instant::now() - Duration::from_secs(3600);
                    need_repaint = true;
                }
            }
            if need_repaint {
                ctx.request_repaint();
            }
        }
        // Hasil cek versi latar (sekali jalan per klik/startup).
        if let Some(rx) = &self.updates.rx {
            let done: Vec<crate::app::update::UpdateOutcome> = rx.try_iter().collect();
            if let Some(last) = done.into_iter().last() {
                let lang = self.lang;
                self.updates.status = match last {
                    crate::app::update::UpdateOutcome::Newer(v) => lang.f2(
                        "Versi baru tersedia: {} (kini {}).",
                        v,
                        env!("CARGO_PKG_VERSION"),
                    ),
                    crate::app::update::UpdateOutcome::Current(v) => {
                        lang.f1("Sudah versi terbaru ({}).", v)
                    }
                    crate::app::update::UpdateOutcome::Failed(e) => {
                        lang.f1("Gagal cek versi: {}", lang.tr_status(&e))
                    }
                };
                self.updates.rx = None;
            }
        }
    }
}

impl AsisLogApp {
    pub(crate) fn render_toolbar(&mut self, root: &mut egui::Ui, ctx: &egui::Context) {
        let lang = self.lang;
        // Layar Penuh (dulu "Zen"): 1 baris dinamis ramping, menghemat ~150px vertikal
        if self.zen_mode {
            egui::Panel::top("zen_toolbar").show(root, |ui| {
                ui.horizontal(|ui| {
                    logo_icons::paint_logo(ui, 20.0);
                    ui.strong("AsisLog");
                    ui.separator();
                    if !self.tabs.is_empty() {
                        let cur_idx = self.current.min(self.tabs.len() - 1);
                        ui.label(format!("Tab: {}", self.tabs[cur_idx].display_name()));
                        if self.tabs.len() > 1 {
                            crate::ui::icons::menu_drop_down(ui, lang.tr("Ganti tab"), |ui| {
                                for (i, t) in self.tabs.iter().enumerate() {
                                    if ui.selectable_label(i == self.current, t.display_name()).clicked() {
                                        self.current = i;
                                        ui.close();
                                    }
                                }
                            });
                        }
                    }
                    // Search busy indicator in full screen (the search row
                    // is hidden here, so this is the only visible cue).
                    if !self.tabs.is_empty() {
                        let cur_idx = self.current.min(self.tabs.len() - 1);
                        let t = &self.tabs[cur_idx];
                        if t.doc.search_in_progress || t.filter_rx.is_some() {
                            ui.separator();
                            ui.spinner();
                            let dark = ui.visuals().dark_mode;
                            let col = if dark { egui::Color32::YELLOW } else { egui::Color32::from_rgb(150, 100, 0) };
                            let what = if t.doc.search_in_progress { lang.tr("Mencari…") } else { lang.tr("Memfilter…") };
                            let pct = if t.doc.search_in_progress && t.search_total > 0 {
                                format!(" {}%", (t.search_scanned.saturating_mul(100) / t.search_total).min(100))
                            } else {
                                String::new()
                            };
                            let shown = if t.search_grand_total > 0 { t.search_grand_total } else { t.doc.hits.len() as u64 };
                            let txt = if t.doc.search_in_progress {
                                format!("{}{} · {}", what, pct, lang.f1("{} hasil", format_count(shown)))
                            } else {
                                what.to_string()
                            };
                            if ui
                                .add(egui::Label::new(egui::RichText::new(txt).color(col)).sense(egui::Sense::click()))
                                .on_hover_text(lang.tr("Buka HUD pencarian melayang"))
                                .clicked()
                            {
                                self.zen_search_open = true;
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(lang.tr("Keluar Layar Penuh (F11)")).on_hover_text(lang.tr("Kembalikan bilah kontrol lengkap (F11)")).clicked() {
                            self.zen_mode = false;
                            self.cfg_dirty = true;
                        }
                        if ui.button(lang.tr("Cari (Ctrl+F)")).on_hover_text(lang.tr("Buka HUD pencarian melayang")).clicked() {
                            self.zen_search_open = !self.zen_search_open;
                        }
                        if ui.button(lang.tr("Palet (Ctrl+Shift+P)")).clicked() {
                            self.palette_open = true;
                            self.palette_query.clear();
                            self.palette_selected = 0;
                        }
                    });
                });
            });
            return;
        }

        // ---- bar bilah atas standar: menubar desktop + tab ----
        // Desain: 1 baris menu (File/Riwayat/Workspace/Tampilan/Alat/Bantuan)
        // + kanan utilitas ringkas. Anti-bertumpuk: horizontal tunggal
        // (tanpa wrap) agar fokus user tetap ke kolom Cari di bawahnya.
        egui::Panel::top("toolbar").show(root, |ui| {
            // Aksi tertunda dari menu (dieksekusi setelah pinjam UI selesai).
            let mut goto_open = false;
            let mut export_open = false;
            let mut open_marks = false;
            let mut open_hl = false;
            let mut open_scratch = false;
            let mut toggle_analyze = false;
            let mut scope_open = false;
            let mut range_open_menu = false;
            let mut folder_open = false;
            let mut ext_open = false;
            let mut copy_path = false;
            ui.horizontal(|ui| {
                // Logo vektor AsisLog anti-tofu & DPI-crisp.
                logo_icons::paint_logo(ui, 24.0);
                ui.strong("AsisLog");
                ui.separator();
                // Menu File: semua aksi berkas dalam satu submenu desktop.
                crate::ui::icons::menu_drop_down(ui, lang.tr("File"), |ui| {
                    if ui.button(lang.tr("Buka file…")).on_hover_text(lang.tr("Buka file log (Ctrl+O)")).clicked() {
                        self.open_dialog();
                        ui.close();
                    }
                    if ui.button(lang.tr("Buka URL…")).on_hover_text(lang.tr("Unduh http(s) ke temp lalu buka")).clicked() {
                        self.url_open = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Tempel teks…")).on_hover_text(lang.tr("Tempel teks (Ctrl+V) lalu buka sebagai file")).clicked() {
                        self.paste_open = true;
                        ui.close();
                    }
                    ui.separator();
                    let has_tab = !self.tabs.is_empty();
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Ekspor hasil…"))).on_hover_text(lang.tr("Simpan hasil pencarian ke file baru")).clicked() {
                        export_open = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Ke baris…"))).on_hover_text(lang.tr("Ke nomor baris, persen, akhir, atau cap waktu (Ctrl+G)")).clicked() {
                        goto_open = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Buka folder file"))).clicked() {
                        folder_open = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Buka di aplikasi"))).clicked() {
                        ext_open = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Salin path penuh"))).clicked() {
                        copy_path = true;
                        ui.close();
                    }
                });
                // Riwayat file + favorit.
                crate::ui::icons::menu_drop_down(ui, lang.tr("Riwayat"), |ui| {
                    let mut open: Option<PathBuf> = None;
                    let mut missing_recent: Option<String> = None;
                    let mut fav_toggle: Option<String> = None;
                    if !self.favorites.is_empty() {
                        ui.label(lang.tr("Favorit:"));
                        for r in self.favorites.clone() {
                            ui.horizontal(|ui| {
                                let name = PathBuf::from(&r)
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| r.clone());
                                if ui.button(name).on_hover_text(r.clone()).clicked() {
                                    let p = PathBuf::from(&r);
                                    if p.exists() {
                                        open = Some(p);
                                    } else {
                                        self.global_status = lang.f1("File favorit tak ditemukan: {}", &r);
                                    }
                                    ui.close();
                                }
                                if ui
                                    .small_button("F")
                                    .on_hover_text(lang.tr("Lepas favorit"))
                                    .clicked()
                                {
                                    fav_toggle = Some(r);
                                }
                            });
                        }
                        ui.separator();
                    }
                    ui.label(lang.tr("Terakhir dibuka:"));
                    if self.recent.is_empty() {
                        ui.label(lang.tr("Belum ada riwayat."));
                    }
                    for r in self.recent.clone() {
                        ui.horizontal(|ui| {
                            let name = PathBuf::from(&r)
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| r.clone());
                            if ui.button(name).on_hover_text(r.clone()).clicked() {
                                let p = PathBuf::from(&r);
                                if p.exists() {
                                    open = Some(p);
                                } else {
                                    missing_recent = Some(r.clone());
                                }
                                ui.close();
                            }
                            let is_fav = self.favorites.iter().any(|f| f == &r);
                            if ui
                                .small_button(if is_fav { "[F]" } else { "F" })
                                .on_hover_text(lang.tr("Jadikan favorit"))
                                .clicked()
                            {
                                fav_toggle = Some(r);
                            }
                        });
                    }
                    if let Some(m) = missing_recent {
                        self.recent.retain(|p| p != &m);
                        self.save_config();
                        self.global_status =
                            lang.f1("File tidak ditemukan, dihapus dari riwayat: {}", m);
                    }
                    if let Some(f) = fav_toggle {
                        if self.favorites.iter().any(|x| x == &f) {
                            self.favorites.retain(|x| x != &f);
                        } else {
                            self.favorites.insert(0, f);
                            self.favorites.truncate(20);
                        }
                        self.save_config();
                    }
                    ui.separator();
                    if ui.button(lang.tr("Bersihkan riwayat")).clicked() {
                        // Via modal konfirmasi (tak langsung).
                        self.confirm = Some(ConfirmAction::ClearRecent);
                        ui.close();
                    }
                    if let Some(p) = open {
                        self.open_file(p);
                    }
                });
                // Menu Alat: semua perkakas dalam satu submenu (anti-bertumpuk).
                crate::ui::icons::menu_drop_down(ui, lang.tr("Alat"), |ui| {
                    let has_tab = !self.tabs.is_empty();
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Ke baris…"))).on_hover_text(lang.tr("Ke nomor baris, persen, akhir, atau cap waktu (Ctrl+G)")).clicked() {
                        goto_open = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Cakupan…"))).on_hover_text(lang.tr("Batasi pencarian ke rentang baris")).clicked() {
                        scope_open = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_tab, egui::Button::new(lang.tr("Rentang waktu…"))).on_hover_text(lang.tr("Tampilkan hanya baris dalam rentang cap waktu")).clicked() {
                        range_open_menu = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(lang.tr("Penanda")).on_hover_text(lang.tr("Panel penanda (Ctrl+Shift+B)")).clicked() {
                        open_marks = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Sorotan…")).on_hover_text(lang.tr("Aturan highlight kustom")).clicked() {
                        open_hl = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Catatan")).on_hover_text(lang.tr("Scratchpad: catatan + base64/JWT/JSON/SQL")).clicked() {
                        open_scratch = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Analisis")).on_hover_text(lang.tr("Analisis Log (Parser · SQL · Gabung)")).clicked() {
                        toggle_analyze = true;
                        ui.close();
                    }
                });
                // Workspace produk: N log + filter + set sorotan + rentang waktu.
                crate::ui::icons::menu_drop_down(ui, lang.tr("Workspace"), |ui| {
                    if ui
                        .button(lang.tr("Simpan workspace…"))
                        .on_hover_text(lang.tr("Simpan tab + filter + set sorotan ke 1 file JSON"))
                        .clicked()
                    {
                        let def = "workspace-asislog.json".to_string();
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("JSON", &["json"])
                            .set_file_name(def)
                            .save_file()
                        {
                            self.save_workspace_to(&p);
                        }
                        ui.close();
                    }
                    if ui
                        .button(lang.tr("Buka workspace…"))
                        .on_hover_text(lang.tr("Buka N log + filter + set sorotan dari file"))
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("JSON", &["json"])
                            .pick_file()
                        {
                            match crate::store::load_workspace(&p) {
                                Ok(ws) => self.open_workspace(ws),
                                Err(e) => self.global_status = lang.tr_status(&e),
                            }
                        }
                        ui.close();
                    }
                });
                // Menu Tampilan ringkas & modern: tema, font, font UI, bahasa
                crate::ui::icons::menu_drop_down(ui, lang.tr("Tampilan"), |ui| {
                    ui.label(lang.tr("Tema:"));
                    for t in Tema::semua() {
                        if ui.selectable_label(self.tema == *t, t.nama_in(lang)).clicked() {
                            self.tema = *t;
                            self.cfg_dirty = true;
                        }
                    }
                    ui.separator();
                    ui.label(lang.tr("Font Log:"));
                    for f in ["Bawaan", "JetBrains Mono", "Consolas"] {
                        if ui.selectable_label(self.font_family == f, lang.font_name(f)).clicked() {
                            self.font_family = f.to_string();
                            self.apply_fonts(ctx);
                            self.cfg_dirty = true;
                        }
                    }
                    ui.separator();
                    // Ukuran font teks log (terpisah dari zoom UI Ctrl+=/-).
                    ui.label(lang.tr("Ukuran font log:"));
                    let mut font_to: Option<f32> = None;
                    let mut reset_size = false;
                    ui.horizontal(|ui| {
                        if ui.small_button(" − ").on_hover_text(lang.tr("Perkecil font log (Ctrl+Scroll ke bawah)")).clicked() {
                            font_to = Some(self.log_font - 1.0);
                        }
                        let mut v = self.log_font;
                        let r = ui.add(
                            egui::DragValue::new(&mut v)
                                .range(Self::LOG_FONT_MIN..=Self::LOG_FONT_MAX)
                                .speed(0.2)
                                .suffix(" pt"),
                        );
                        if r.changed() {
                            font_to = Some(v);
                        }
                        if ui.small_button(" + ").on_hover_text(lang.tr("Perbesar font log (Ctrl+Scroll ke atas)")).clicked() {
                            font_to = Some(self.log_font + 1.0);
                        }
                        if ui
                            .add_enabled(self.text_size_changed(), egui::Button::new(lang.tr("Bawaan (100%)")).small())
                            .on_hover_text(lang.tr("Kembalikan font log ke 14 pt dan zoom ke 100% (Ctrl+0)"))
                            .clicked()
                        {
                            reset_size = true;
                        }
                    });
                    ui.weak(lang.tr("Tip: Ctrl + scroll mouse di atas log · Ctrl+0 = bawaan"));
                    if let Some(v) = font_to {
                        self.set_log_font(ctx, v);
                    }
                    if reset_size {
                        self.reset_text_size(ctx);
                    }
                    ui.separator();
                    ui.label(lang.tr("Panel hasil:"));
                    let mut hidden = self.results_hidden;
                    if ui.checkbox(&mut hidden, lang.tr("Sembunyikan panel hasil (Ctrl+J)")).changed() {
                        self.toggle_results_hidden();
                    }
                    let mut min = self.results_min;
                    if ui
                        .add_enabled(!self.results_hidden, egui::Checkbox::new(&mut min, lang.tr("Ciutkan ke judul saja")))
                        .on_hover_text(lang.tr("Pencarian baru tidak membuka panel hasil otomatis"))
                        .changed()
                    {
                        self.results_min = min;
                        self.cfg_dirty = true;
                    }
                    ui.separator();
                    ui.label(lang.tr("Font UI:"));
                    for (key, label) in [("system", lang.tr("Sistem")), ("default", lang.tr("Bawaan"))] {
                        if ui.selectable_label(self.ui_font == key, label).clicked() {
                            self.ui_font = key.to_string();
                            self.apply_fonts(ctx);
                            self.cfg_dirty = true;
                        }
                    }
                    ui.separator();
                    ui.label(lang.tr("Bahasa:"));
                    for l in [crate::i18n::Lang::Id, crate::i18n::Lang::En] {
                        if ui.selectable_label(lang == l, l.label()).clicked() {
                            self.set_lang(l);
                        }
                    }
                });

                // Menu Bantuan desktop: pintasan + tentang dalam submenu.
                crate::ui::icons::menu_drop_down(ui, lang.tr("Bantuan"), |ui| {
                    if ui.button(lang.tr("Daftar pintasan (F1)")).clicked() {
                        self.shortcuts_open = true;
                        ui.close();
                    }
                    if ui.button(lang.f1("Tentang AsisLog v{}", env!("CARGO_PKG_VERSION"))).on_hover_text(lang.tr("Versi + log fitur")).clicked() {
                        self.about_open = true;
                        ui.close();
                    }
                });

                // Tombol utilitas ringkas di kanan: Palet, Bagi, Layar Penuh, Pengaturan
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(lang.tr("Pengaturan"))
                        .on_hover_text(lang.tr("Pengaturan AsisLog (Ctrl+,)"))
                        .clicked()
                    {
                        self.options_open = !self.options_open;
                    }
                    if ui.button(lang.tr("Layar Penuh (F11)")).on_hover_text(lang.tr("Layar Penuh: sembunyikan kontrol ke 1 baris ramping (F11)")).clicked() {
                        self.zen_mode = true;
                        self.cfg_dirty = true;
                    }
                    if ui
                        .add(egui::Button::selectable(self.split_view, lang.tr("Bagi")))
                        .on_hover_text(lang.tr("Dual-pane: panel hasil selalu terbuka lebar"))
                        .clicked()
                    {
                        self.split_view = !self.split_view;
                        self.cfg_dirty = true;
                        if self.split_view
                            && let Some(t) = self.tabs.get_mut(self.current) {
                                t.results_collapsed = false;
                            }
                    }
                    if ui.button(lang.tr("Palet")).on_hover_text("Command Palette (Ctrl+Shift+P)").clicked() {
                        self.palette_open = true;
                        self.palette_query.clear();
                        self.palette_selected = 0;
                    }
                    ui.separator();
                    // Tabs take the space between the menus and the
                    // utilities: one chrome row instead of two.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.separator();
                        self.render_tab_strip(ui, ctx);
                    });
                });
            });
            // Terapkan aksi menu File/Alat yang tertunda (di luar pinjam UI).
            if !self.tabs.is_empty() {
                let cur = self.current.min(self.tabs.len() - 1);
                if goto_open {
                    self.tabs[cur].goto_open = true;
                }
                if export_open {
                    self.tabs[cur].export_open = true;
                }
                if open_marks {
                    self.tabs[cur].show_bookmarks = !self.tabs[cur].show_bookmarks;
                }
                if scope_open {
                    self.tabs[cur].scope_open = true;
                }
                if folder_open {
                    let p = self.tabs[cur].doc.path.clone();
                    let mut st = String::new();
                    show_in_explorer(&p, &mut st, self.lang);
                    self.tabs[cur].doc.status = st;
                }
                if ext_open {
                    let p = self.tabs[cur].doc.path.clone();
                    let mut st = String::new();
                    open_in_default_app(&p, &mut st, self.lang);
                    self.tabs[cur].doc.status = st;
                }
                if copy_path {
                    let p = self.tabs[cur].doc.path.display().to_string();
                    ctx.copy_text(p);
                    self.tabs[cur].doc.status = lang.tr("Path penuh disalin.").to_string();
                }
            }
            if open_hl {
                self.hl_form.open = true;
            }
            if open_scratch {
                self.scratch.open = true;
            }
            if toggle_analyze {
                self.analyze_open = !self.analyze_open;
            }
            if range_open_menu {
                self.range_open = true;
            }
        });
    }

    /// Tab strip, drawn in the menu row (one row instead of two).
    /// P1-15: middle click closes; drag reorders; right click = context
    /// menu (close / move / rename / copy path / open folder).
    fn render_tab_strip(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
            // P1-15: klik-tengah tutup; drag reorder; klik kanan menu konteks
            // (tutup / pindah / rename / salin path / buka folder).
            if !self.tabs.is_empty() {
                egui::ScrollArea::horizontal()
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let mut close_idx: Option<usize> = None;
                            let mut ctx_action: Option<(usize, u8)> = None;
                            let mut move_tab: Option<(usize, isize)> = None;
                            let n_tabs = self.tabs.len();
                            for (i, t) in self.tabs.iter().enumerate() {
                                let sel = i == self.current;
                                let base = t.display_name();
                                // No "* " prefix: in every editor `*` means "unsaved
                                // changes" — misleading in a read-only viewer.
                                let name = base.to_string();
                                let lab = ui.selectable_label(sel, name).on_hover_text(t.doc.path.display().to_string());
                                // Klik tengah = tutup (klogg parity).
                                if lab.middle_clicked() {
                                    close_idx = Some(i);
                                }
                                if lab.clicked() {
                                    self.current = i;
                                }
                                // Drag-reorder: seret tab ke posisi tetangga.
                                if lab.drag_started() {
                                    self.tab_drag = Some(i);
                                }
                                if lab.hovered()
                                    && let Some(src) = self.tab_drag
                                        && src != i && ctx.input(|inp| inp.pointer.button_down(egui::PointerButton::Primary)) {
                                            move_tab = Some((src, i as isize - src as isize));
                                            self.tab_drag = Some(i);
                                        }
                                // Menu konteks tab (klik kanan).
                                let lang2 = self.lang;
                                lab.context_menu(|ui| {
                                    if ui.button(lang2.tr("Tutup tab ini")).clicked() {
                                        ctx_action = Some((i, 0));
                                        ui.close();
                                    }
                                    if ui.button(lang2.tr("Tutup tab lainnya")).clicked() {
                                        ctx_action = Some((i, 1));
                                        ui.close();
                                    }
                                    if ui.button(lang2.tr("Tutup semua tab")).clicked() {
                                        ctx_action = Some((i, 2));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.add_enabled(i > 0, egui::Button::new(lang2.tr("Pindahkan ke kiri"))).clicked() {
                                        ctx_action = Some((i, 5));
                                        ui.close();
                                    }
                                    if ui.add_enabled(i + 1 < n_tabs, egui::Button::new(lang2.tr("Pindahkan ke kanan"))).clicked() {
                                        ctx_action = Some((i, 6));
                                        ui.close();
                                    }
                                    if ui.button(lang2.tr("Ubah nama tab…")).clicked() {
                                        ctx_action = Some((i, 7));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(lang2.tr("Salin path penuh")).clicked() {
                                        ctx_action = Some((i, 3));
                                        ui.close();
                                    }
                                    if ui.button(lang2.tr("Buka folder file")).clicked() {
                                        ctx_action = Some((i, 4));
                                        ui.close();
                                    }
                                });
                                if ui.small_button("×").clicked() {
                                    close_idx = Some(i);
                                }
                            }
                            if ctx.input(|inp| !inp.pointer.button_down(egui::PointerButton::Primary)) {
                                self.tab_drag = None;
                            }
                            if let Some((src, delta)) = move_tab {
                                let to = (src as isize + delta).clamp(0, self.tabs.len() as isize - 1) as usize;
                                self.move_tab(src, to);
                            }
                            if let Some((i, act)) = ctx_action {
                                match act {
                                    0 => close_idx = Some(i),
                                    1 => {
                                        // Tutup semua kecuali i (klogg parity).
                                        for (j, t) in self.tabs.iter_mut().enumerate() {
                                            if j != i {
                                                t.index_cancel.store(true, Ordering::Relaxed);
                                                t.search_cancel.store(true, Ordering::Relaxed);
                                                t.marker_cancel.store(true, Ordering::Relaxed);
                                            }
                                        }
                                        let keep_path = self.tabs[i].doc.path.clone();
                                        let keep_archive = self.tabs[i].archive_src.clone();
                                        let mut kept = None;
                                        for t in self.tabs.drain(..) {
                                            let is_keep = t.doc.path == keep_path
                                                && t.archive_src == keep_archive;
                                            if is_keep {
                                                kept = Some(t);
                                            } else if let Some(tmp) = t.temp_path {
                                                let _ = std::fs::remove_file(&tmp);
                                                if let Some(dir) = tmp.parent() {
                                                    let _ = std::fs::remove_dir(dir);
                                                }
                                            }
                                        }
                                        self.tabs.clear();
                                        if let Some(t) = kept {
                                            self.tabs.push(t);
                                        }
                                        self.current = 0;
                                        self.session_dirty = true;
                                        self.sync_watch();
                                    }
                                    2 => {
                                        for t in self.tabs.iter_mut() {
                                            t.index_cancel.store(true, Ordering::Relaxed);
                                            t.search_cancel.store(true, Ordering::Relaxed);
                                            t.marker_cancel.store(true, Ordering::Relaxed);
                                        }
                                        self.tabs.clear();
                                        self.sync_watch();
                                    }
                                    3 => {
                                        let p = self.tabs[i].doc.path.display().to_string();
                                        ui.ctx().copy_text(p);
                                    }
                                    4 => {
                                        let p = self.tabs[i].doc.path.clone();
                                        let mut st = String::new();
                                        show_in_explorer(&p, &mut st, self.lang);
                                        if let Some(t) = self.tabs.get_mut(i) {
                                            t.doc.status = st;
                                        }
                                    }
                                    5 => {
                                        if i > 0 {
                                            self.move_tab(i, i - 1);
                                        }
                                    }
                                    6 => {
                                        if i + 1 < self.tabs.len() {
                                            self.move_tab(i, i + 1);
                                        }
                                    }
                                    7 => {
                                        self.tab_rename_idx = Some(i);
                                        self.tab_rename_text = self.tabs[i].alias.clone().unwrap_or_default();
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(i) = close_idx {
                                self.tabs[i].index_cancel.store(true, Ordering::Relaxed);
                                self.tabs[i].search_cancel.store(true, Ordering::Relaxed);
                                self.tabs[i].marker_cancel.store(true, Ordering::Relaxed);
                                let tab = self.tabs.remove(i);
                                // Bersihkan temp ekstrak arsip (best effort).
                                if let Some(t) = tab.temp_path {
                                    let _ = std::fs::remove_file(&t);
                                    if let Some(dir) = t.parent() {
                                        let _ = std::fs::remove_dir(dir);
                                    }
                                }
                                if self.current >= self.tabs.len() && !self.tabs.is_empty() {
                                    self.current = self.tabs.len() - 1;
                                }
                                self.session_dirty = true;
                                self.sync_watch();
                            }
                        });
                    });
            }
    }
}
