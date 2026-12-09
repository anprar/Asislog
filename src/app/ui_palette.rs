// English comments: Command palette (Ctrl+Shift+P) fuzzy action registry.

use crate::ui::theme::Tema;
use super::AsisLogApp;
use super::actions::{open_in_default_app, show_in_explorer};

pub struct PaletteAction {
    pub title: &'static str,
    pub shortcut: &'static str,
    pub category: &'static str,
    pub id: &'static str,
}

pub const PALETTE_ACTIONS: &[PaletteAction] = &[
    PaletteAction { title: "Buka file log…", shortcut: "Ctrl+O", category: "File", id: "open_file" },
    PaletteAction { title: "Fokus pencarian", shortcut: "Ctrl+F", category: "Navigasi", id: "focus_search" },
    PaletteAction { title: "Toggle Layar Penuh (Kepadatan)", shortcut: "F11", category: "Tampilan", id: "toggle_zen" },
    PaletteAction { title: "Panel belah (dual-pane hasil)", shortcut: "", category: "Tampilan", id: "toggle_split" },
    PaletteAction { title: "Toggle Ikuti log (LIVE)", shortcut: "Ctrl+Shift+F", category: "Log", id: "toggle_follow" },
    PaletteAction { title: "Ke baris / cap waktu…", shortcut: "Ctrl+G", category: "Navigasi", id: "goto_line" },
    PaletteAction { title: "Ke awal file", shortcut: "Ctrl+Home", category: "Navigasi", id: "goto_top" },
    PaletteAction { title: "Ke akhir file", shortcut: "Ctrl+End", category: "Navigasi", id: "goto_bottom" },
    PaletteAction { title: "Tampilkan semua baris (sorot hasil)", shortcut: "", category: "Tampilan", id: "view_all" },
    PaletteAction { title: "Tampilkan hanya baris yang cocok", shortcut: "", category: "Tampilan", id: "view_matches" },
    PaletteAction { title: "Fokus kolom Filter", shortcut: "", category: "Navigasi", id: "focus_filter" },
    PaletteAction { title: "Cakupan baris…", shortcut: "", category: "Navigasi", id: "open_scope" },
    PaletteAction { title: "Rentang waktu…", shortcut: "", category: "Navigasi", id: "open_time_range" },
    PaletteAction { title: "Ekspor hasil pencarian…", shortcut: "Ctrl+E", category: "Ekspor", id: "export_hits" },
    PaletteAction { title: "Tiket Markdown Jira (1-klik)", shortcut: "", category: "Ekspor", id: "export_jira" },
    PaletteAction { title: "Tambah / Hapus Penanda baris", shortcut: "Ctrl+B", category: "Penanda", id: "toggle_bookmark" },
    PaletteAction { title: "Panel Penanda", shortcut: "Ctrl+Shift+B", category: "Penanda", id: "toggle_marks_panel" },
    PaletteAction { title: "Catatan / Scratchpad (Base64/JWT/SQL)", shortcut: "", category: "Alat", id: "open_scratch" },
    PaletteAction { title: "Aturan Sorotan Warna", shortcut: "", category: "Tampilan", id: "open_highlights" },
    PaletteAction { title: "Simpan Workspace…", shortcut: "", category: "Workspace", id: "save_workspace" },
    PaletteAction { title: "Buka Workspace…", shortcut: "", category: "Workspace", id: "open_workspace" },
    PaletteAction { title: "Tampilan Kolom SQL (Toggle)", shortcut: "", category: "Tampilan", id: "toggle_sql_cols" },
    PaletteAction { title: "Panel Histogram Waktu ERROR (Toggle)", shortcut: "", category: "Investigasi", id: "toggle_hist" },
    PaletteAction { title: "Agregasi Top-N Error / Sesi", shortcut: "", category: "Investigasi", id: "open_top_n" },
    PaletteAction { title: "Hex Peek (Mode biner aman)", shortcut: "", category: "Investigasi", id: "open_hex_peek" },
    PaletteAction { title: "Analisis Log (Parser/SQL/Gabung)", shortcut: "", category: "Investigasi", id: "open_analyze" },
    PaletteAction { title: "Tema: Sistem (Otomatis OS)", shortcut: "", category: "Tema", id: "theme_system" },
    PaletteAction { title: "Tema: Gelap", shortcut: "", category: "Tema", id: "theme_dark" },
    PaletteAction { title: "Tema: Terang", shortcut: "", category: "Tema", id: "theme_light" },
    PaletteAction { title: "Tema: Kontras Tinggi", shortcut: "", category: "Tema", id: "theme_contrast" },
    PaletteAction { title: "Tema: Monokai", shortcut: "", category: "Tema", id: "theme_monokai" },
    PaletteAction { title: "Tema: Senja Biru", shortcut: "", category: "Tema", id: "theme_dusk" },
    PaletteAction { title: "Tema: Solarized Gelap", shortcut: "", category: "Tema", id: "theme_solar_dark" },
    PaletteAction { title: "Tema: Solarized Terang", shortcut: "", category: "Tema", id: "theme_solar_light" },
    PaletteAction { title: "Tema: Ultra Gelap", shortcut: "", category: "Tema", id: "theme_ultra_dark" },
    PaletteAction { title: "Ganti bahasa / Switch language", shortcut: "", category: "Tampilan", id: "toggle_language" },
    PaletteAction { title: "Zoom: Perbesar (+10%)", shortcut: "Ctrl+=", category: "Tampilan", id: "zoom_in" },
    PaletteAction { title: "Zoom: Perkecil (-10%)", shortcut: "Ctrl+-", category: "Tampilan", id: "zoom_out" },
    PaletteAction { title: "Zoom: Reset (100%)", shortcut: "Ctrl+0", category: "Tampilan", id: "zoom_reset" },
    PaletteAction { title: "Font log: Perbesar (+1 pt)", shortcut: "Ctrl+Scroll", category: "Tampilan", id: "log_font_up" },
    PaletteAction { title: "Font log: Perkecil (-1 pt)", shortcut: "Ctrl+Scroll", category: "Tampilan", id: "log_font_down" },
    PaletteAction { title: "Font log: Reset (14 pt)", shortcut: "", category: "Tampilan", id: "log_font_reset" },
    PaletteAction { title: "Tampilkan/sembunyikan panel hasil", shortcut: "Ctrl+J", category: "Tampilan", id: "results_panel" },
    PaletteAction { title: "Lipat Baris / Word Wrap (Toggle)", shortcut: "W", category: "Tampilan", id: "toggle_wrap" },
    PaletteAction { title: "Cari Cepat (QuickFind)", shortcut: "/", category: "Navigasi", id: "open_quickfind" },
    PaletteAction { title: "Pengaturan AsisLog…", shortcut: "Ctrl+,", category: "Bantuan", id: "open_options" },
    PaletteAction { title: "Tentang AsisLog (versi + log fitur)", shortcut: "", category: "Bantuan", id: "open_about" },
    PaletteAction { title: "Buka Folder File (Explorer)", shortcut: "", category: "Alat", id: "open_folder" },
    PaletteAction { title: "Buka File di Aplikasi Default", shortcut: "", category: "Alat", id: "open_external" },
    PaletteAction { title: "Daftar Pintasan Keyboard", shortcut: "F1", category: "Bantuan", id: "open_shortcuts" },
    PaletteAction { title: "Muat ulang file", shortcut: "F5", category: "File", id: "reload_file" },
    PaletteAction { title: "Keluar aplikasi", shortcut: "Ctrl+Q", category: "File", id: "quit_app" },
];

impl AsisLogApp {
    pub(crate) fn render_palette(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut close = false;
        let mut execute_action: Option<&'static str> = None;

        // Filter actions with fuzzy score (match in both languages)
        let query = self.palette_query.trim().to_lowercase();
        let matched: Vec<&'static PaletteAction> = PALETTE_ACTIONS
            .iter()
            .filter(|act| {
                if query.is_empty() {
                    true
                } else {
                    let title_id = act.title.to_lowercase();
                    let title_en = lang.tr(act.title).to_lowercase();
                    let cat_id = act.category.to_lowercase();
                    let cat_en = lang.tr(act.category).to_lowercase();
                    title_id.contains(&query)
                        || title_en.contains(&query)
                        || cat_id.contains(&query)
                        || cat_en.contains(&query)
                }
            })
            .collect();

        if matched.is_empty() {
            self.palette_selected = 0;
        } else if self.palette_selected >= matched.len() {
            self.palette_selected = matched.len() - 1;
        }

        // Handle keyboard navigation for palette
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) && !matched.is_empty() {
            self.palette_selected = (self.palette_selected + 1).min(matched.len() - 1);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) && !matched.is_empty() {
            self.palette_selected = self.palette_selected.saturating_sub(1);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) && !matched.is_empty() {
            execute_action = Some(matched[self.palette_selected].id);
            close = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }

        egui::Window::new(lang.tr("Palet Perintah"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 70.0])
            .fixed_size([540.0, 360.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(">");
                    let re = ui.add(
                        egui::TextEdit::singleline(&mut self.palette_query)
                            .hint_text(lang.tr("Ketik nama perintah..."))
                            .desired_width(460.0),
                    );
                    re.request_focus();
                    if ui.small_button("×").on_hover_text(lang.tr("Tutup (Esc)")).clicked() {
                        close = true;
                    }
                });
                ui.separator();

                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if matched.is_empty() {
                            ui.label(lang.tr("Tidak ada aksi yang cocok."));
                        } else {
                            for (i, act) in matched.iter().enumerate() {
                                let is_sel = i == self.palette_selected;
                                ui.horizontal(|ui| {
                                    let resp = ui.selectable_label(is_sel, lang.tr(act.title));
                                    if resp.clicked() {
                                        execute_action = Some(act.id);
                                        close = true;
                                    }
                                    if !act.shortcut.is_empty() {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.weak(act.shortcut);
                                        });
                                    }
                                });
                            }
                        }
                    });
            });

        if let Some(act) = execute_action {
            self.execute_palette_action(act, ctx);
        }
        if close {
            self.palette_open = false;
        }
    }

    fn execute_palette_action(&mut self, id: &str, ctx: &egui::Context) {
        match id {
            "open_file" => self.open_dialog(),
            "focus_search" => {
                if self.zen_mode {
                    self.zen_search_open = true;
                }
                ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cari")));
            }
            "toggle_zen" => {
                self.zen_mode = !self.zen_mode;
                self.cfg_dirty = true;
                let lang = self.lang;
                self.global_status = if self.zen_mode {
                    lang.tr("Layar Penuh aktif (F11 untuk kembali).").to_string()
                } else {
                    lang.tr("Layar Penuh dinonaktifkan.").to_string()
                };
            }
            "toggle_follow" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.doc.follow = !tab.doc.follow;
                    tab.doc.stick_bottom = tab.doc.follow;
                }
            }
            "goto_line" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.goto_open = true;
                }
            }
            "export_hits" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.export_open = true;
                }
            }
            "export_jira" => {
                let lang = self.lang;
                if let Some(tab) = self.current_tab_mut() {
                    let path = std::env::temp_dir().join(format!("tiket-jira-{}.md", std::process::id()));
                    match tab.doc.export_ticket_to_file(&path, &tab.search_text, 10) {
                        Ok(n) => tab.doc.status = lang.f2("Tiket disimpan ({} hasil): {}", n, path.display()),
                        Err(e) => tab.doc.status = lang.tr_status(&e),
                    }
                }
            }
            "toggle_bookmark" => {
                if let Some(tab) = self.current_tab_mut() {
                    let ln = tab.selected_line;
                    tab.doc.toggle_bookmark(ln);
                    tab.marks_dirty = true;
                    tab.refresh_mode_map();
                }
            }
            "toggle_marks_panel" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.show_bookmarks = !tab.show_bookmarks;
                }
            }
            "toggle_split" => {
                self.split_view = !self.split_view;
                self.cfg_dirty = true;
                if self.split_view
                    && let Some(t) = self.current_tab_mut() {
                        t.results_collapsed = false;
                    }
            }
            "open_scratch" => self.scratch.open = true,
            "open_highlights" => self.hl_form.open = true,
            "save_workspace" => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .set_file_name("workspace-asislog.json")
                    .save_file()
                {
                    self.save_workspace_to(&p);
                }
            }
            "open_workspace" => {
                if let Some(p) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
                    match crate::store::load_workspace(&p) {
                        Ok(ws) => self.open_workspace(ws),
                        Err(e) => self.global_status = e,
                    }
                }
            }
            "toggle_sql_cols" => {
                self.sql_cols_enabled = !self.sql_cols_enabled;
                self.cfg_dirty = true;
            }
            "toggle_hist" => self.hist_panel_open = !self.hist_panel_open,
            "open_top_n" => {
                self.top_n.open = true;
                if !self.tabs.is_empty() {
                    let cur = self.current.min(self.tabs.len() - 1);
                    self.start_top_n(cur, crate::engine::top_n::TopKind::Errors);
                }
            }
            "open_hex_peek" => self.hex_peek_open = true,
            "open_analyze" => self.analyze_open = true,
            "theme_system" => { self.tema = Tema::Sistem; self.cfg_dirty = true; }
            "theme_dark" => { self.tema = Tema::Gelap; self.cfg_dirty = true; }
            "theme_light" => { self.tema = Tema::Terang; self.cfg_dirty = true; }
            "theme_contrast" => { self.tema = Tema::KontrasTinggi; self.cfg_dirty = true; }
            "theme_monokai" => { self.tema = Tema::Monokai; self.cfg_dirty = true; }
            "theme_dusk" => { self.tema = Tema::SenjaBiru; self.cfg_dirty = true; }
            "theme_solar_dark" => { self.tema = Tema::SolarGelap; self.cfg_dirty = true; }
            "theme_solar_light" => { self.tema = Tema::SolarTerang; self.cfg_dirty = true; }
            "theme_ultra_dark" => { self.tema = Tema::UltraGelap; self.cfg_dirty = true; }
            "toggle_language" => {
                use crate::i18n::Lang;
                self.set_lang(if self.lang == Lang::En { Lang::Id } else { Lang::En });
            }
            "zoom_in" => self.bump_zoom(ctx, self.zoom + 0.1),
            "zoom_out" => self.bump_zoom(ctx, self.zoom - 0.1),
            "zoom_reset" => self.bump_zoom(ctx, 1.0),
            "log_font_up" => self.set_log_font(ctx, self.log_font + 1.0),
            "log_font_down" => self.set_log_font(ctx, self.log_font - 1.0),
            "log_font_reset" => self.set_log_font(ctx, Self::LOG_FONT_DEFAULT),
            "results_panel" => self.toggle_results_hidden(),
            "toggle_wrap" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.word_wrap = !tab.word_wrap;
                    tab.wrap_rows_cache.clear();
                    self.cfg_dirty = true;
                }
            }
            "open_quickfind" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.qf_open = true;
                    tab.qf_match = None;
                    tab.qf_msg = None;
                }
            }
            "open_options" => self.options_open = true,
            "open_about" => self.about_open = true,
            "open_folder" => {
                let lang = self.lang;
                if let Some(tab) = self.current_tab_mut() {
                    let p = tab.doc.path.clone();
                    let mut st = String::new();
                    show_in_explorer(&p, &mut st, lang);
                    tab.doc.status = st;
                }
            }
            "open_external" => {
                let lang = self.lang;
                if let Some(tab) = self.current_tab_mut() {
                    let p = tab.doc.path.clone();
                    let mut st = String::new();
                    open_in_default_app(&p, &mut st, lang);
                    tab.doc.status = st;
                }
            }
            "goto_top" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.top_row = 0;
                    tab.doc.stick_bottom = false;
                }
            }
            "goto_bottom" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.top_row = tab.total_view_rows().saturating_sub(tab.last_visible.max(1));
                    tab.doc.stick_bottom = true;
                }
            }
            "view_all" | "view_matches" => {
                let mode = if id == "view_all" {
                    super::ViewMode::All
                } else {
                    super::ViewMode::Hits
                };
                if let Some(tab) = self.current_tab_mut() {
                    tab.view_mode = mode;
                    tab.refresh_mode_map();
                }
            }
            "focus_filter" => {
                if !self.zen_mode {
                    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("saring")));
                }
            }
            "open_scope" => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.scope_open = true;
                }
            }
            "open_time_range" => self.range_open = true,
            "open_shortcuts" => self.shortcuts_open = true,
            "reload_file" => self.reload_current_tab(),
            "quit_app" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
    }
}
