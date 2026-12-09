// English comments: Main log viewport (virtual scroll, highlights, strip map)
// + P0-1 word wrap, P0-2 text selection, P0-5 quickfind bar, P1-12 scope dim.
#![allow(unused_imports)]

use std::time::{Duration, Instant};

use crate::engine::{format_count, format_size};
use crate::ui::{
    icons::{icon_button, Icon},
    viewer,
};
use super::*;

impl AsisLogApp {
    pub(crate) fn render_viewport(&mut self, root: &mut egui::Ui, ctx: &egui::Context, cur_idx: usize) {
        // Status fokus dihitung SEBELUM pinjam tab (navigasi keyboard di
        // bawah butuh tahu apakah caret sedang di kolom teks).
        let (field_focused, dialog_open) = self.focus_state(ctx);
        let lang = self.lang;
        // Shortcut tabel untuk navigasi viewport: dihitung sebelum pinjam
        // tab (&self vs &mut tab tak boleh berdampingan).
        let typing_vp = field_focused || dialog_open;
        let go_home_plain = self.scut_pressed(ctx, "home_plain", true, typing_vp, dialog_open);
        let go_end_plain = self.scut_pressed(ctx, "end_plain", true, typing_vp, dialog_open);
        // Spasi = paging ala pembaca, TAPI jangan rebut tombol yang sedang
        // fokus (Spasi = klik tombol itu — perilaku UI standar).
        let btn_focused = !typing_vp && ctx.memory(|m| m.focused().is_some());
        let go_page_down =
            !btn_focused && self.scut_pressed(ctx, "page_down", true, typing_vp, dialog_open);
        let go_page_up =
            !btn_focused && self.scut_pressed(ctx, "page_up", true, typing_vp, dialog_open);
        let go_save_sel = self.scut_pressed(ctx, "save_selection", true, typing_vp, dialog_open);
        let mut cfg_dirty_after = false;
        let session_after = false;
        // Ctrl+wheel over the log = log font size (applied after the tab
        // borrow ends).
        let mut font_step: i32 = 0;
        let cur_log_font = self.log_font;
        // ---- viewport utama: memakai seluruh sisa tinggi CentralPanel ----
        egui::CentralPanel::default().show(root, |ui| {
            // Ukur panel SEBELUM alokasi apa pun. Setelah konten digambar,
            // `ui.max_rect()` ikut memuai mengikuti konten (bisa ratusan px
            // di luar panel) — memakainya untuk baris aksi membuat tombol
            // tergambar di ATAS daftar log, dan indikator melayang di tengah.
            let panel = ui.max_rect();
            let avail = panel.size();
            let rh = self.row_h();
            let rules = self.hl_compiled.clone();
            let sql_cols_enabled = self.sql_cols_enabled;
            let wrap_on = self.tabs[cur_idx].word_wrap;
            let dark = self.tema_state.1;
            // `/` mungkin ditekan frame ini; baris QuickFind harus sudah
            // kebagian ruang sejak frame pertama muncul (bukan satu frame
            // menimpa baris aksi).
            let slash_now = !field_focused && !dialog_open && !self.palette_open
                && ctx.input(|i| {
                    i.key_pressed(egui::Key::Slash)
                        && (!i.modifiers.any() || i.modifiers.shift_only())
                });
            let qf_open_now = self.tabs[cur_idx].qf_open || slash_now;
            let mut toggle_wrap = false;
            let mut clear_sel = false;
            let mut select_all = false;
            let mut copy_sel = false;
            let mut qf_open_new = false;
            let mut qf_dir: Option<bool> = None;
            // --- Semua rect dihitung EKSPLISIT dari `panel`. Tidak ada satu
            //     pun yang ditempatkan lewat kursor UI: begitu daftar log
            //     digambar, kursor sudah berada jauh di bawah panel dan
            //     tidak lagi mewakili posisi yang kita inginkan. ---
            let action_h = 30.0;
            let qf_h = if qf_open_now { 26.0 } else { 0.0 };
            let action_rect = egui::Rect::from_min_max(
                egui::pos2(panel.left(), panel.bottom() - action_h),
                panel.max,
            );
            let qf_rect = egui::Rect::from_min_max(
                egui::pos2(panel.left(), action_rect.top() - qf_h),
                egui::pos2(panel.right(), action_rect.top()),
            );
            // Horizontal lane only when something is actually wider than
            // the list (measured last frame); short lines = no dead bar.
            let list_w_est = avail.x.max(200.0) - (16.0 + 4.0 + 28.0 + 6.0);
            let h_overflow = {
                let t = &mut self.tabs[cur_idx];
                if !wrap_on && (t.h_scroll > 0.0 || t.h_content_w > list_w_est + 1.0) {
                    t.hbar_latched = true;
                }
                t.hbar_latched
            };
            let hbar_h = if wrap_on || !h_overflow { 0.0 } else { 14.0 };
            // Tinggi log = sisa panel di atas baris aksi (dan QuickFind bila
            // terbuka). Bila Lipat mati, sisakan 14px di bawah daftar untuk
            // lajur geser mendatar buatan sendiri (satu-satunya scrollbar
            // mendatar).
            let log_h = (qf_rect.top() - panel.top()).max(60.0);
            let list_h = (log_h - hbar_h).max(60.0);
            let tab = &mut self.tabs[cur_idx];
            let total_rows = tab.total_view_rows();
            // Tinggi baris RIIL = ukuran font + jarak antar baris. `row_h()`
            // hanyalah perkiraan; memakainya membuat jumlah baris melebihi
            // tinggi daftar sehingga baris meluber dan bilah geser terdorong
            // keluar panel. Nilai riil diukur `vertical_rows` tiap frame.
            let pitch = ROW_PITCH.with(|p| p.get());
            let pitch = if pitch > 1.0 {
                pitch
            } else {
                rh + ui.spacing().item_spacing.y
            };
            let visible = ((list_h / pitch).floor() as u64).clamp(1, 400);
            tab.last_visible = visible;

            // Wheel: gulir per baris — hanya bila tidak ada dialog/palet dan
            // kursor berada di viewport. Sengaja baca RAW delta saja:
            // smooth_scroll_delta adalah gema meluruh dari event yang sama
            // (memakainya juga = scroll ganda / hanyut tanpa input).
            let mouse_in_viewport = ui.rect_contains_pointer(panel);
            let ctrl_wheel = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
            if ctrl_wheel && !dialog_open && !self.palette_open && mouse_in_viewport {
                // Ctrl+scroll: ukuran font log (tanpa menggulir). Delta
                // dikumpulkan: satu takik roda = 1 pt, touchpad halus tidak
                // melonjak puluhan pt sekaligus.
                let dy = ctx.input(|i| crate::ui::raw_wheel(i).y);
                if dy != 0.0 {
                    let acc = FONT_WHEEL_ACC.with(|a| a.get()) + dy;
                    let steps = (acc / 40.0).trunc();
                    FONT_WHEEL_ACC.with(|a| a.set(acc - steps * 40.0));
                    font_step = steps as i32;
                }
            } else if !dialog_open && !self.palette_open && mouse_in_viewport {
                // (No `field_focused` gate: the wheel is not keyboard input.
                // Typing in Cari / the HUD and then scrolling the log is
                // the normal "search, keep reading" flow.)
                // Geser mendatar: wheel horizontal (trackpad) atau Shift+wheel.
                // Hanya berguna saat Lipat mati (baris panjang).
                if !wrap_on {
                    let (dx, shift) = ctx.input(|i| (crate::ui::raw_wheel(i).x, i.modifiers.shift));
                    let hdelta = if dx != 0.0 { dx } else if shift { ctx.input(|i| crate::ui::raw_wheel(i).y) } else { 0.0 };
                    if hdelta != 0.0 {
                        let max_h = (tab.h_content_w - 400.0).max(0.0);
                        tab.h_scroll = (tab.h_scroll - hdelta).clamp(0.0, max_h);
                    }
                }
                let delta_y = ctx.input(|i| crate::ui::raw_wheel(i).y);
                if delta_y != 0.0 && !ctx.input(|i| i.modifiers.shift) {
                    let step = ((delta_y.abs() / 20.0).ceil() as u64).clamp(1, 50);
                    if delta_y < 0.0 {
                        tab.top_row = (tab.top_row + step).min(total_rows.saturating_sub(1));
                        if tab.doc.follow
                            && tab.top_row + visible >= total_rows.saturating_sub(2)
                        {
                            tab.doc.stick_bottom = true;
                        }
                    } else {
                        tab.top_row = tab.top_row.saturating_sub(step);
                        tab.doc.stick_bottom = false;
                    }
                }
            }
            // Paging step: wrapped rows vary in height, so page by the rows
            // that were fully visible last frame (no unseen line skipped).
            let page = if wrap_on { tab.wrap_fit.clamp(1, visible) } else { visible };
            // Keyboard atas/bawah PgUp/PgDn + wrap/selection/quickfind keys.
            // (QuickFind open but unfocused: arrows still scroll the log.)
            // Selection keys + copy are gated ONLY on a focused text field
            // (which owns arrows / Ctrl+C itself). The broader gate below
            // also trips on any focused non-text widget (font DragValue,
            // a button reached by Tab) or the non-modal search HUD, which
            // silently swallowed Ctrl+C after blocking lines.
            let text_focus = ctx.text_edit_focused();
            let mut shift_sel = false;
            if !text_focus {
                // Shift+Up/Down (1 baris) / Shift+PgUp/PgDn (1 layar): blok
                // baris dari baris aktif, untuk disalin (Ctrl+C).
                let (ss, kd, ku, kpd, kpu) = ctx.input(|i| {
                    (
                        i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command,
                        i.key_pressed(egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::PageDown),
                        i.key_pressed(egui::Key::PageUp),
                    )
                });
                if ss && (kd || ku || kpd || kpu) {
                    let delta: i64 = if kd {
                        1
                    } else if ku {
                        -1
                    } else if kpd {
                        page as i64
                    } else {
                        -(page as i64)
                    };
                    tab.sel_extend_rows(delta, page);
                }
                shift_sel = ss;
                // P0-2: Ctrl+C / Ctrl+Insert / Ctrl+X salin seleksi.
                // egui-winit turns plain Ctrl+C into `Event::Copy` (no
                // Key::C) but ONLY when Ctrl is the sole modifier: with
                // Shift still held right after Shift+panah / Shift+klik it
                // sends Key::C + Ctrl+Shift instead, which used to be
                // rejected here -> "sudah diblok tapi tidak bisa dicopy".
                let ctrl_copy = ctx.input(|i| {
                    i.events.iter().any(|e| matches!(e, egui::Event::Copy | egui::Event::Cut))
                        || ((i.modifiers.ctrl || i.modifiers.command)
                            && !i.modifiers.alt
                            && (i.key_pressed(egui::Key::C) || i.key_pressed(egui::Key::Insert)))
                });
                // No block: copy the current line (sel_copy_text fallback).
                if ctrl_copy {
                    copy_sel = true;
                }
            }
            if !field_focused && !dialog_open {
                if !shift_sel && ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    tab.top_row = (tab.top_row + 1).min(total_rows.saturating_sub(1));
                    if tab.doc.follow && tab.top_row + visible >= total_rows.saturating_sub(2) {
                        tab.doc.stick_bottom = true;
                    }
                }
                if !shift_sel && ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    tab.top_row = tab.top_row.saturating_sub(1);
                    tab.doc.stick_bottom = false;
                }
                if !shift_sel && ctx.input(|i| i.key_pressed(egui::Key::PageDown)) {
                    tab.top_row = (tab.top_row + page).min(total_rows.saturating_sub(1));
                }
                if !shift_sel && ctx.input(|i| i.key_pressed(egui::Key::PageUp)) {
                    tab.top_row = tab.top_row.saturating_sub(page);
                    tab.doc.stick_bottom = false;
                }
                if go_page_down {
                    tab.top_row = (tab.top_row + page).min(total_rows.saturating_sub(1));
                    if tab.doc.follow && tab.top_row + visible >= total_rows.saturating_sub(2) {
                        tab.doc.stick_bottom = true;
                    }
                }
                if go_page_up {
                    tab.top_row = tab.top_row.saturating_sub(page);
                    tab.doc.stick_bottom = false;
                }
                if go_home_plain {
                    tab.top_row = 0;
                    tab.selected_line = tab.row_to_line(0).unwrap_or(1);
                    tab.doc.stick_bottom = false;
                }
                if go_end_plain {
                    tab.top_row = total_rows.saturating_sub(visible);
                    tab.doc.stick_bottom = true;
                }
                // (Sengaja tanpa re-stick pasif di sini: menempel ulang
                // hanya saat baris BARU tiba — lihat pin di bawah. Re-stick
                // pasif membuat scroll manual mental balik ke bawah.)
                // P0-1: W toggle word wrap (tanpa modifier, di luar ketik).
                if ctx.input(|i| i.key_pressed(egui::Key::W) && !i.modifiers.any()) {
                    toggle_wrap = true;
                }
                // P0-2: Ctrl+A select-all.
                if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::A)) {
                    select_all = true;
                }
                // Escape menghapus seleksi bila ada.
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && tab.sel_has_any() {
                    clear_sel = true;
                }
                // P0-5: `/` (forward) / `?` (Shift+/) buka quickfind.
                let slash = ctx.input(|i| {
                    i.key_pressed(egui::Key::Slash)
                        && (!i.modifiers.any() || i.modifiers.shift_only())
                });
                if slash {
                    qf_open_new = true;
                    qf_dir = Some(!ctx.input(|i| i.modifiers.shift));
                }
            }
            if toggle_wrap {
                tab.word_wrap = !tab.word_wrap;
                tab.wrap_rows_cache.clear();
                cfg_dirty_after = true;
            }
            if select_all {
                let total_lines_now = if tab.doc.index.complete {
                    tab.doc.index.total_lines
                } else {
                    tab.doc.line_count_estimate()
                };
                tab.sel_anchor = Some(1);
                tab.sel_cols = None;
                tab.sel_active = Some(total_lines_now.max(1));
                tab.sel_portion = None;
                tab.sel_extra.clear();
            }
            if clear_sel {
                tab.sel_clear();
            }
            if copy_sel {
                copy_selection(tab, ctx, lang);
            }
            if go_save_sel {
                save_selection_dialog(tab, lang);
            }
            if qf_open_new && !tab.qf_open {
                tab.qf_open = true;
                tab.qf_match = None;
                tab.qf_msg = None;
                if let Some(fwd) = qf_dir {
                    tab.qf_forward = fwd;
                }
            }
            // Pin follow: menempel di bawah HANYA saat baris baru tiba
            // (total_rows tumbuh) selagi menempel. Scroll manual ke atas
            // melepas pin dan melepasnya tetap — tanpa re-stick pasif,
            // semua input scroll (wheel/drag/keyboard) bebas bergerak.
            if tab.doc.follow && tab.doc.stick_bottom && total_rows > tab.follow_total {
                tab.top_row = total_rows.saturating_sub(visible);
            }
            tab.follow_total = total_rows;
            tab.top_row = tab.top_row.min(total_rows.saturating_sub(1));

            // Ambil baris viewport (decode kepala 16 KiB saja; baris
            // 100 MB tak pernah dirender penuh — anti-freeze C-C6).
            let start_row = tab.top_row;
            let mut rows: Vec<(u64, u64, String)> = Vec::new();
            for r in start_row..(start_row + visible).min(total_rows) {
                let Some(ln) = tab.row_to_line(r) else { continue };
                let txt = match tab.doc.get_line_head(ln, crate::engine::HEAD_BYTES) {
                    Some((mut head, total_b, true)) => {
                        head.push_str(&format!(
                            " …(+{} B)",
                            crate::engine::format_count(
                                total_b.saturating_sub(head.len() as u64)
                            )
                        ));
                        head
                    }
                    Some((head, _, false)) => head,
                    None => String::from("…"),
                };
                rows.push((r, ln, txt));
            }
            let cur_hit_line = tab
                .current_hit
                .and_then(|c| tab.doc.hits.get(c))
                .map(|h| h.line);
            let total_lines = if tab.doc.index.complete {
                tab.doc.index.total_lines
            } else {
                tab.doc.line_count_estimate()
            };
            // Marker peta kepadatan: hasil cari (teal), penanda (biru),
            // aktif (hijau). Disampling maks ~1200 titik.
            let mut markers: Vec<(f32, egui::Color32)> = Vec::new();
            if total_lines > 0 {
                let total_f = total_lines as f64;
                let frac = |line: u64| ((line as f64 / total_f).clamp(0.0, 1.0)) as f32;
                let stride = (tab.doc.hits.len() / 1200).max(1);
                for (i, h) in tab.doc.hits.iter().enumerate() {
                    if i % stride != 0 {
                        continue;
                    }
                    markers.push((frac(h.line), egui::Color32::from_rgb(70, 210, 200)));
                }
                for b in &tab.doc.bookmarks {
                    markers.push((frac(b.line), egui::Color32::from_rgb(90, 160, 255)));
                }
                if let Some(c) = tab.current_hit.and_then(|c| tab.doc.hits.get(c)) {
                    markers.push((frac(c.line), egui::Color32::GREEN));
                }
            }
            let digits = total_lines.to_string().len().max(4);
            // Cakupan aktif (P1-12: baris di luar cakupan dirender redup).
            let scope = tab.scope;
            // Area log setinggi log_h persis (kolom daftar + strip + slider).
            // Koordinat ABSOLIS dari `panel`, bukan lewat kursor UI: kolom
            // strip dan bilah kanan harus selalu menempel di batas kanan
            // jendela — tidak pernah bergeser, tidak pernah mengecil ketika
            // teks baris pendek, dan tidak terdorong keluar ketika teks
            // baris panjang.
            let total_w = avail.x.max(200.0);
            let area_rect = egui::Rect::from_min_size(
                egui::pos2(panel.left(), panel.top()),
                egui::vec2(total_w, log_h),
            );

            // Kolom kanan gaya minimap UltraEdit: strip peta 16px + bilah
            // 28px, celah tepi 6px agar tidak mepet, divider 1px.
            let edge_gap = 6.0;
            let gap_mid = 4.0;
            let strip_w = 16.0;
            let bar_w = 28.0;
            let right_w = strip_w + gap_mid + bar_w + edge_gap;
            let list_w = (area_rect.width() - right_w).max(120.0);

            let list_rect = egui::Rect::from_min_size(area_rect.min, egui::vec2(list_w, list_h));
            // Lajur geser: slot tetap DI BAWAH daftar (bukan lewat kursor,
            // yang posisinya bergantung pada tinggi konten yang baru digambar).
            let hbar_rect = egui::Rect::from_min_size(
                egui::pos2(area_rect.left(), list_rect.bottom()),
                egui::vec2(list_w, hbar_h),
            );
            let strip_rect = egui::Rect::from_min_size(
                egui::pos2(area_rect.right() - right_w, area_rect.top()),
                egui::vec2(strip_w, log_h),
            );
            let bar_rect = egui::Rect::from_min_size(
                egui::pos2(area_rect.right() - bar_w - edge_gap, area_rect.top()),
                egui::vec2(bar_w, log_h),
            );

            // 1. Kolom daftar log.
            //    Lipat ON  : teks melipat ke lebar jendela (tanpa geser).
            //    Lipat OFF : konten digeser sendiri lewat `h_scroll` dan
            //                 digambar lajur geser di bawah (tanpa ScrollArea
            //                 agar klik/drag/double-click baris tetap lewat
            //                 ke seleksi seperti biasa).
            let h_scroll = if wrap_on { 0.0 } else { tab.h_scroll.max(0.0) };
            let content_rect = egui::Rect::from_min_size(
                egui::pos2(list_rect.left() - h_scroll, list_rect.top()),
                egui::vec2(list_w, list_h),
            );
            let mut measured_w = 0.0f32;
            ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                ui.set_clip_rect(list_rect);
                // Resolve once per frame (cached by Doc); both wrap branches share it.
                let syntax_lang = tab.doc.effective_lang();
                let (w, pitch, fit) = vertical_rows(
                    ui, tab, &rows, cur_hit_line, digits, dark, &rules,
                    sql_cols_enabled, lang, scope, if wrap_on { Some(list_w) } else { None },
                    syntax_lang,
                );
                // Wrapped rows have different heights: page by the rows that
                // were FULLY visible this frame (never skip unseen lines).
                tab.wrap_fit = fit;
                measured_w = w + h_scroll;
                if pitch > 1.0 {
                    ROW_PITCH.with(|p| p.set(pitch));
                }
            });
            // Search/filter busy: 3px progress line on top of the log list,
            // visible in every layout (also Layar Penuh, where the search
            // row with its "Mencari…" text is hidden).
            if tab.doc.search_in_progress || tab.filter_rx.is_some() {
                let y = list_rect.top();
                let line = egui::Rect::from_min_max(
                    egui::pos2(list_rect.left(), y),
                    egui::pos2(list_rect.right(), y + 3.0),
                );
                let col = if dark {
                    egui::Color32::from_rgb(240, 200, 60)
                } else {
                    egui::Color32::from_rgb(200, 130, 0)
                };
                let p = ui.painter_at(line);
                p.rect_filled(line, 0.0, col.gamma_multiply(0.25));
                if tab.doc.search_in_progress && tab.search_total > 0 {
                    let frac = (tab.search_scanned as f64 / tab.search_total as f64).clamp(0.0, 1.0) as f32;
                    let mut done = line;
                    done.set_right(line.left() + line.width() * frac);
                    p.rect_filled(done, 0.0, col);
                } else {
                    // Indeterminate: a sliding segment.
                    let t = ctx.input(|i| i.time) as f32;
                    let seg = line.width() * 0.2;
                    let x = line.left() + ((t * 0.6).fract() * (line.width() + seg)) - seg;
                    let s = egui::Rect::from_min_max(
                        egui::pos2(x.max(line.left()), line.top()),
                        egui::pos2((x + seg).min(line.right()), line.bottom()),
                    );
                    p.rect_filled(s, 0.0, col);
                }
                ctx.request_repaint_after(Duration::from_millis(60));
            }
            // Kunci lebar konten di frame ini untuk underpinning lajur geser.
            if measured_w > 0.0 {
                tab.h_content_w = measured_w;
            }
            // Clamp offset setelah pengukuran (konten baru bisa lebih lebar
            // setelah geser ke kiri; makin ke kanan tidak pernah melebihi).
            if !wrap_on {
                let max_scroll = (tab.h_content_w - list_w).max(0.0);
                tab.h_scroll = tab.h_scroll.clamp(0.0, max_scroll);
            } else {
                tab.h_scroll = 0.0;
            }

            // Lajur geser mendatar (hanya saat Lipat mati & konten lebih
            // lebar). Sama seperti bilah vertikal: klik trek = satu halaman,
            // drag thumb = geser bebas, hover = info posisi. Tak pernah
            // menimpa baris log — punya slot sendiri di bawah daftar.
            if hbar_h > 0.0 {
              ui.scope_builder(egui::UiBuilder::new().max_rect(hbar_rect), |ui| {
                let content_w = tab.h_content_w;
                let overflow = content_w - list_w;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(list_w, hbar_h),
                    egui::Sense::click_and_drag(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(
                    rect,
                    3.0,
                    if dark {
                        egui::Color32::from_gray(30)
                    } else {
                        egui::Color32::from_gray(226)
                    },
                );
                if overflow > 1.0 {
                    let pad = 2.0;
                    let track_w = (rect.width() - pad * 2.0).max(1.0);
                    let ratio = (list_w / content_w).clamp(0.02, 1.0);
                    let thumb_w = ((track_w * ratio).max(28.0)).min(track_w);
                    let max_scroll = overflow.max(1.0);
                    let frac = (tab.h_scroll / max_scroll).clamp(0.0, 1.0);
                    let thumb_x = rect.left() + pad + (track_w - thumb_w) * frac;
                    let thumb = egui::Rect::from_min_size(
                        egui::pos2(thumb_x, rect.top() + 2.0),
                        egui::vec2(thumb_w, (rect.height() - 4.0).max(4.0)),
                    );
                    painter.rect_filled(
                        thumb,
                        3.0,
                        if dark {
                            egui::Color32::from_gray(120)
                        } else {
                            egui::Color32::from_gray(140)
                        },
                    );
                    if resp.clicked() {
                        // Klik thumb = mulai drag; klik trek = satu halaman.
                        let origin = ctx.input(|i| i.pointer.press_origin());
                        let on_thumb = origin.map(|p| thumb.contains(p)).unwrap_or(false);
                        if !on_thumb {
                            let dir = if let Some(p) = resp.interact_pointer_pos() {
                                if p.x < thumb.left() { -1.0 } else { 1.0 }
                            } else {
                                0.0
                            };
                            tab.h_scroll =
                                (tab.h_scroll + dir * (list_w * 0.9)).clamp(0.0, max_scroll);
                        }
                    }
                    if resp.dragged()
                        && let Some(p) = resp.interact_pointer_pos() {
                            let rel = (p.x - rect.left() - pad - thumb_w * 0.5)
                                .max(0.0)
                                .min((track_w - thumb_w).max(0.0));
                            tab.h_scroll = if (track_w - thumb_w) > 0.0 {
                                rel / (track_w - thumb_w) * max_scroll
                            } else {
                                0.0
                            };
                            tab.h_scroll = tab.h_scroll.clamp(0.0, max_scroll);
                        }
                    resp.on_hover_text(lang.f2("Geser mendatar: {} / {} px", format_count(tab.h_scroll as u64), format_count(content_w as u64)));
                } else {
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 2.0, rect.top() + 4.0),
                            egui::vec2((rect.width() - 4.0).max(1.0), 5.0),
                        ),
                        2.0,
                        if dark {
                            egui::Color32::from_gray(52)
                        } else {
                            egui::Color32::from_gray(198)
                        },
                    );
                }
              });
            }
            // 3. Strip peta: klik = lompat ke posisi file (selalu tertambat di kanan)
            ui.scope_builder(egui::UiBuilder::new().max_rect(strip_rect), |ui| {
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(strip_w, log_h),
                    egui::Sense::click(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(
                    rect,
                    0.0,
                    egui::Color32::from_gray(if dark { 26 } else { 235 }),
                );
                // Density, not presence: hotspots bright, typical faint
                // (`hot_levels`). Columns: left 3px = ERROR/minute time
                // histogram (violet), body = ERROR (red), right 5px = WARN
                // (amber). Search/bookmark ticks are drawn on top.
                let band = |painter: &egui::Painter, i: usize, n: usize, x0: f32, x1: f32, c: egui::Color32| {
                    let y0 = rect.top() + (i as f32 / n as f32) * rect.height();
                    let y1 = rect.top() + ((i + 1) as f32 / n as f32) * rect.height();
                    painter.rect_filled(
                        egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1.max(y0 + 1.0))),
                        0.0,
                        c,
                    );
                };
                if let Some(m) = tab.marker_bits.as_ref() {
                    let el = crate::app::hot_levels(&m.err);
                    let wl = crate::app::hot_levels(&m.warn);
                    let n = el.len().max(1);
                    for (i, l) in wl.iter().enumerate() {
                        if *l > 0.0 {
                            band(&painter, i, n, rect.right() - 5.0, rect.right(),
                                egui::Color32::from_rgba_unmultiplied(225, 170, 40, (255.0 * l) as u8));
                        }
                    }
                    for (i, l) in el.iter().enumerate() {
                        if *l > 0.0 {
                            band(&painter, i, n, rect.left() + 3.0, rect.right() - 5.0,
                                egui::Color32::from_rgba_unmultiplied(225, 60, 60, (255.0 * l) as u8));
                        }
                    }
                }
                if let Some(h) = tab.time_hist.as_ref() {
                    let lv = crate::app::hot_levels(&h.counts);
                    let n = lv.len().max(1);
                    for (i, l) in lv.iter().enumerate() {
                        if *l > 0.0 {
                            band(&painter, i, n, rect.left(), rect.left() + 3.0,
                                egui::Color32::from_rgba_unmultiplied(170, 110, 255, (255.0 * l) as u8));
                        }
                    }
                }
                for (f, c) in &markers {
                    let y = rect.top() + f.clamp(0.0, 1.0) * rect.height();
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(rect.left(), y - 1.0),
                            egui::vec2(rect.width(), 2.0),
                        ),
                        0.0,
                        *c,
                    );
                }
                // Divider 1px di tepi kiri strip (pemisah daftar vs minimap).
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left(), rect.top()),
                        egui::vec2(1.0, rect.height()),
                    ),
                    0.0,
                    if dark { egui::Color32::from_gray(60) } else { egui::Color32::from_gray(190) },
                );
                if total_rows > 0 {
                    let f = tab.top_row as f64 / total_rows as f64;
                    let y = rect.top() + (f.clamp(0.0, 1.0) as f32) * rect.height();
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(rect.left(), y - 1.5),
                            egui::vec2(rect.width(), 3.0),
                        ),
                        1.0,
                        if dark { egui::Color32::WHITE } else { egui::Color32::BLACK },
                    );
                }
                if resp.clicked()
                    && let Some(p) = resp.interact_pointer_pos() {
                        let f = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
                        tab.top_row = ((f * total_rows as f64) as u64)
                            .min(total_rows.saturating_sub(1));
                        tab.doc.stick_bottom = tab.doc.follow
                            && tab.top_row + visible >= total_rows.saturating_sub(2);
                        if let Some(ln) = tab.row_to_line(tab.top_row) {
                            tab.selected_line = ln;
                            tab.record_nav(ln);
                        }
                    }
                if resp.hovered() {
                    if let Some(pos) = resp.hover_pos() {
                        let f = ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
                        let target_row = (f * total_rows as f64) as u64;
                        if let Some(ln) = tab.row_to_line(target_row) {
                            let preview = tab.doc.get_line_head(ln, 160)
                                .map(|(t, _, _)| t)
                                .unwrap_or_default();
                            let preview_clean = preview.trim();
                            resp.on_hover_ui(|ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(lang.f1("Baris #{}", format_count(ln)));
                                    ui.label(format!("({:.1}%)", f * 100.0));
                                });
                                if !preview_clean.is_empty() {
                                    ui.label(egui::RichText::new(preview_clean).monospace());
                                }
                                ui.separator();
                                ui.small(lang.tr("Klik untuk lompat ke baris ini"));
                            });
                        }
                    }
                } else {
                    let bits = tab.marker_bits.as_ref();
                    let eb = bits.map(|b| b.err_buckets()).unwrap_or(0);
                    let wb = bits.map(|b| b.warn_buckets()).unwrap_or(0);
                    resp.on_hover_text(lang.f4("Teal: hasil pencarian ({})\nBiru: penanda ({})\nMerah: kepadatan ERROR, makin terang makin padat ({} dari 512 bagian)\nKuning (tepi kanan): kepadatan WARN ({} dari 512 bagian)\nUngu (tepi kiri): ERROR per menit\nHijau: hasil aktif - Putih: posisi viewport\nKlik: lompat ke posisi", format_count(tab.doc.hits.len() as u64), format_count(tab.doc.bookmarks.len() as u64), eb, wb));
                }
            });

            // 3. Bilah gulir standar (tertambat kanan + celah tepi):
            //    panah = 1 baris (tahan = ulang), klik trek = 1 halaman ke
            //    arah pointer, drag thumb relatif, Shift+drag = presisi per
            //    baris, Shift+klik = lompat, klik kanan = menu.
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                let track_h = (log_h - 28.0 * self.zoom).max(60.0);
                let rect = egui::Rect::from_min_size(
                    bar_rect.min,
                    egui::vec2(bar_w, track_h),
                );
                let out = crate::ui::vscroll::show(
                    ui, rect, tab.top_row, total_rows, visible, page, dark, lang,
                );
                if let Some(t) = out.top_row {
                    tab.top_row = t.min(total_rows.saturating_sub(1));
                    // Mendarat di dasar + follow = menempel lagi;
                    // di tempat lain = lepas (tanpa re-stick pasif).
                    tab.doc.stick_bottom = tab.doc.follow
                        && tab.top_row + visible >= total_rows.saturating_sub(2);
                }
                let resp = out.response;
                // Tooltip jujur: posisi + sisa baris agar jelas sudah dasar/belum.
                {
                    let remain = total_rows.saturating_sub(tab.top_row + visible.min(total_rows));
                    let pct = if total_rows > 0 {
                        tab.top_row as f64 / total_rows as f64 * 100.0
                    } else {
                        0.0
                    };
                    let tip = if remain == 0 {
                        lang.f3("Baris {} / {} · {}% — sudah di dasar", format_count(tab.top_row + 1), format_count(total_rows), format!("{:.0}", pct))
                    } else {
                        lang.f4("Baris {} / {} · {}% — sisa {} baris", format_count(tab.top_row + 1), format_count(total_rows), format!("{:.0}", pct), format_count(remain))
                    };
                    resp.on_hover_text(format!(
                        "{}\n{}",
                        tip,
                        lang.tr("Panah = 1 baris (tahan = ulang) · klik trek = 1 halaman\nDrag thumb = geser · Shift+drag = per baris · Shift+klik = lompat\nKlik kanan = menu gulir")
                    ));
                }
                ui.add_space(4.0);
                if icon_button(ui, Icon::ChevronDown, lang.tr("Ke akhir file (Ctrl+End) — lompat ke dasar")).clicked() {
                    tab.top_row = total_rows.saturating_sub(visible);
                    tab.doc.stick_bottom = true;
                }
            });

            // ---- P0-5: QuickFind bar (di atas baris aksi) ----
            if tab.qf_open {
                let mut close = false;
                let mut next = false;
                let mut prev = false;
                // Slot di atas baris aksi — supaya baris QuickFind tak pernah
                // menimpa tombol aksi bawah.
                ui.scope_builder(egui::UiBuilder::new().max_rect(qf_rect), |qui| {
                qui.horizontal(|ui| {
                    ui.label(lang.tr("Cari cepat:"));
                    let re = ui.add(
                        egui::TextEdit::singleline(&mut tab.qf_text)
                            .id(egui::Id::unique("qf"))
                            .hint_text(lang.tr("Ketik untuk cari instan… (Enter berikutnya)"))
                            .desired_width(240.0),
                    );
                    let is_focused = re.has_focus();
                    if re.changed() {
                        tab.qf_match = None;
                        tab.qf_find(true);
                    }
                    if is_focused && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                        if ctx.input(|i| i.modifiers.shift) {
                            prev = true;
                        } else {
                            next = true;
                        }
                    }
                    if ui.button("‹").on_hover_text(lang.tr("Sebelumnya (Shift+Enter)")).clicked() {
                        prev = true;
                    }
                    if ui.button("›").on_hover_text(lang.tr("Berikutnya (Enter)")).clicked() {
                        next = true;
                    }
                    if !tab.qf_text.trim().is_empty() {
                        let count_text = if let Some((ln, _, _)) = tab.qf_match {
                            lang.f1("Baris {}", format_count(ln))
                        } else {
                            lang.tr("Tidak ditemukan.").to_string()
                        };
                        ui.label(count_text);
                    }
                    if let Some((msg, at)) = &tab.qf_msg
                        && at.elapsed() < Duration::from_secs(3) {
                            ui.weak(lang.tr_status(msg));
                        }
                    if ui.small_button("×").on_hover_text(lang.tr("Tutup (Esc)")).clicked() {
                        close = true;
                    }
                });
                });
                if next {
                    tab.qf_find(true);
                }
                if prev {
                    tab.qf_find(false);
                }
                if close {
                    tab.qf_open = false;
                }
            }

            // Baris aksi bawah: TANPA ScrollArea (satu-satunya scrollbar
            // mendatar milik daftar log). Dua rect eksplisit: kiri/tengah
            // clipped bila sempit, kanan fixed penuh untuk indikator posisi.
            let tab = &mut self.tabs[cur_idx];
            let mut sql_toggle = false;
            let mut sql_next = sql_cols_enabled;
            let mut wrap_toggle = false;
            let mut wrap_next = wrap_on;
            let mut open_folder = false;
            let mut open_ext = false;
            let mut copy_full_path = false;
            // Hitung status dasar sekali untuk indikator kanan.
            let at_end = total_rows > 0 && tab.top_row + visible.min(total_rows.max(1)) >= total_rows;
            let remain_rows = total_rows.saturating_sub(tab.top_row + visible.min(total_rows.max(1)));
            let pos_pct = if total_rows > 0 {
                (tab.top_row as f64 / total_rows as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            // Kanan fixed: indikator posisi; kiri: tombol aksi. Keduanya di
            // DALAM `action_rect` (baris paling bawah panel) — bukan
            // `ui.max_rect()`, yang setelah konten digambar sudah memuai
            // ratusan px ke bawah sehingga baris aksi tergambar menimpa
            // baris log pertama dan indikator melayang di tengah layar.
            let ind_w = 280.0f32.min((action_rect.width() * 0.45).max(120.0));
            let ind_rect = egui::Rect::from_min_max(
                egui::pos2(action_rect.right() - ind_w, action_rect.top()),
                action_rect.max,
            );
            let left_rect = egui::Rect::from_min_max(
                action_rect.min,
                egui::pos2(
                    (ind_rect.left() - 8.0).max(action_rect.left() + 60.0),
                    action_rect.bottom(),
                ),
            );
            VP_LAYOUT.with(|l| {
                *l.borrow_mut() = Some(VpLayout {
                    panel,
                    list: list_rect,
                    hbar: hbar_rect,
                    qf: qf_rect,
                    action: action_rect,
                    ind: ind_rect,
                    visible,
                })
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
            ui.set_clip_rect(left_rect);
            ui.horizontal(|ui| {
                ui.label(lang.f1("Dipilih: baris {}", format_count(tab.selected_line)))
                    .on_hover_text(lang.tr("Baris terpilih (kursor). Rentang yang terlihat ada di kanan."));
                // P0-2: ringkasan multi-seleksi (non-kontigu).
                let ranges = tab.sel_all_ranges();
                if ranges.len() > 1 || tab.sel_portion.is_some() {
                    let n = tab.sel_line_count();
                    let info: String = if tab.sel_portion.is_some() {
                        lang.tr("seleksi teks").to_string()
                    } else {
                        lang.f2("{} baris ({} rentang)", format_count(n), format_count(ranges.len() as u64))
                    };
                    ui.label(info).on_hover_text(lang.tr("Ctrl+klik: tambah/hapus baris ke seleksi."));
                }
                ui.separator();
                // P0-1: toggle wrap — diberi bingkai aktif + tooltip shortcut
                // yang jelas, terpisah dari tombol lain via separator.
                let wrap_resp = ui
                    .selectable_label(wrap_on, lang.tr("Lipat (W)"))
                    .on_hover_text(lang.tr("Word wrap ON/OFF (W): baris panjang dilipat ke lebar jendela"));
                if wrap_resp.clicked()
                {
                    wrap_toggle = true;
                    wrap_next = !wrap_on;
                }
                ui.separator();
                crate::ui::icons::menu_drop_down(ui, lang.tr("Salin"), |ui| {
                    let n_sel = if tab.sel_has_any() { tab.sel_line_count().max(1) } else { 0 };
                    if ui
                        .add_enabled(n_sel > 0, egui::Button::new(lang.f1("Salin seleksi ({} baris) — Ctrl+C", format_count(n_sel))))
                        .on_hover_text(lang.tr("Salin baris yang diblok (klik, Shift+klik / Shift+panah / drag)"))
                        .clicked()
                    {
                        copy_selection(tab, ctx, lang);
                        ui.close();
                    }
                    if ui
                        .button(lang.tr("Simpan seleksi ke file… (Ctrl+S)"))
                        .on_hover_text(lang.tr("Tanpa batas ukuran — untuk blok yang terlalu besar untuk papan klip"))
                        .clicked()
                    {
                        ui.close();
                        save_selection_dialog(tab, lang);
                    }
                    ui.separator();
                    if ui.button(lang.tr("Salin baris ini")).clicked() {
                        match tab.doc.copy_range_text(tab.selected_line, tab.selected_line) {
                            Ok(s) => {
                                ctx.copy_text(s);
                                tab.doc.status = lang.tr("Baris disalin ke papan klip.").to_string();
                            }
                            Err(e) => tab.doc.status = lang.tr_status(&e),
                        }
                        ui.close();
                    }
                    if ui.button(lang.tr("Salin 50 baris")).clicked() {
                        match tab.doc.copy_range_text(tab.selected_line, tab.selected_line + 49) {
                            Ok(s) => {
                                ctx.copy_text(s);
                                tab.doc.status = lang.tr("50 baris disalin.").to_string();
                            }
                            Err(e) => tab.doc.status = lang.tr_status(&e),
                        }
                        ui.close();
                    }
                    if ui.button(lang.tr("Salin + nomor (50 baris)")).on_hover_text(lang.tr("Format \"nomor: isi\"")).clicked() {
                        copy_numbered(tab, ctx, 50);
                        ui.close();
                    }
                    if ui.button(lang.tr("Simpan 200 baris ke file…")).on_hover_text(lang.tr("Tulis 200 baris dari posisi ini ke file baru")).clicked() {
                        let a = tab.selected_line;
                        if let Some(p) = rfd::FileDialog::new().set_file_name("asislog-pilihan.txt").save_file() {
                            match tab.doc.export_range_to_file(&p, a, a + 199) {
                                Ok(n) => tab.doc.status = lang.f2("Disimpan {} baris ke {}.", n, p.display()),
                                Err(e) => tab.doc.status = lang.tr_status(&e),
                            }
                        }
                        ui.close();
                    }
                    if ui.button(lang.tr("Salin sebagai path")).on_hover_text(lang.tr("Salin \"file:baris\" untuk referensi")).clicked() {
                        ctx.copy_text(format!("{}:{}", tab.doc.path.display(), tab.selected_line));
                        tab.doc.status = lang.tr("Path + baris disalin.").to_string();
                        ui.close();
                    }
                });
                // SQL / transaction / checkpoint blocks (NOT the line
                // selection — the old "Salin blok" label read like it).
                crate::ui::icons::menu_drop_down(ui, lang.tr("Blok SQL"), |ui| {
                    if ui.button(lang.tr("Salin blok SQL")).on_hover_text(lang.tr("Statement --INSERT-…/INSERT INTO… s.d. go")).clicked() {
                        copy_block(tab, ctx, 0);
                        ui.close();
                    }
                    if ui.button(lang.tr("Salin blok transaksi")).on_hover_text(lang.tr("BEGIN TRANSACTION s.d. COMMIT/ROLLBACK/go")).clicked() {
                        copy_block(tab, ctx, 1);
                        ui.close();
                    }
                    if ui.button(lang.tr("Salin blok checkpoint")).on_hover_text(lang.tr("--START CHECKPOINT s.d. --FINISH CHECKPOINT")).clicked() {
                        copy_block(tab, ctx, 2);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(lang.tr("Ekspor blok SQL…")).clicked() {
                        export_block(tab, 0, "asislog-blok.sql");
                        ui.close();
                    }
                    if ui.button(lang.tr("Ekspor blok transaksi…")).clicked() {
                        export_block(tab, 1, "asislog-transaksi.sql");
                        ui.close();
                    }
                    if ui.button(lang.tr("Ekspor blok checkpoint…")).clicked() {
                        export_block(tab, 2, "asislog-checkpoint.txt");
                        ui.close();
                    }
                });
                // Integrasi OS dikelompokkan (sudah ada juga di menu File)
                // agar baris aksi tetap muat tanpa perlu scroll kedua.
                crate::ui::icons::menu_drop_down(ui, lang.tr("Berkas"), |ui| {
                    if ui.button(lang.tr("Folder")).on_hover_text(lang.tr("Buka folder file ini di File Explorer")).clicked() {
                        open_folder = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Buka di aplikasi")).on_hover_text(lang.tr("Buka file ini di aplikasi default OS")).clicked() {
                        open_ext = true;
                        ui.close();
                    }
                    if ui.button(lang.tr("Path penuh")).on_hover_text(lang.tr("Salin path penuh file ini")).clicked() {
                        copy_full_path = true;
                        ui.close();
                    }
                });
                ui.separator();
                if ui.selectable_label(sql_cols_enabled, lang.tr("Kolom SQL")).on_hover_text(lang.tr("Tampilan Kolom SQL: pisahkan Timestamp / Sesi / Aksi / Kueri secara terstruktur")).clicked() {
                    sql_toggle = true;
                    sql_next = !sql_cols_enabled;
                }
                // Columnizer from the auto-detected log format (lnav/LogExpert).
                let fmt_name = tab.log_format_idx().map(|i| crate::engine::formats::FORMATS[i].name);
                let tip = match fmt_name {
                    Some(n) => lang.f1("Tampilan kolom format terdeteksi: {}", n),
                    None => lang.tr("Format log tidak dikenali (log4j, Tomcat, Apache/Nginx, syslog)").to_string(),
                };
                if ui
                    .add_enabled(fmt_name.is_some(), egui::Button::selectable(tab.col_view, lang.tr("Kolom format")))
                    .on_hover_text(tip)
                    .clicked()
                {
                    tab.col_view = !tab.col_view;
                }
            });
            });
            // Kanan fixed: indikator posisi yang jujur (Dasar / Sisa N).
            // Selalu tampil penuh; tak pernah dipotong digits.
            ui.scope_builder(egui::UiBuilder::new().max_rect(ind_rect), |ui| {
                ui.set_clip_rect(ind_rect);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // ONE position indicator (status bar no longer repeats
                    // it): visible line range / total · percent.
                    let last_row = (tab.top_row + visible).min(total_rows).saturating_sub(1);
                    let first_ln = tab.row_to_line(tab.top_row).unwrap_or(1);
                    let last_ln = tab.row_to_line(last_row).unwrap_or(first_ln);
                    let approx = if tab.doc.index.complete { "" } else { "~" };
                    let text = lang.f4(
                        "Baris {}–{} / {} · {}",
                        format_count(first_ln),
                        format_count(last_ln),
                        format!("{}{}", approx, format_count(total_rows)),
                        if at_end { "100%".to_string() } else { format!("{:.0}%", pos_pct) },
                    );
                    let tip = if at_end {
                        lang.tr("Sudah di dasar file — tidak ada celah tersisa").to_string()
                    } else {
                        lang.f1("Sisa {} baris di bawah. Klik ▼ di bilah kanan untuk ke dasar.", format_count(remain_rows))
                    };
                    if at_end {
                        ui.colored_label(egui::Color32::from_rgb(60, 200, 120), text).on_hover_text(tip);
                    } else {
                        ui.label(text).on_hover_text(tip);
                    }
                });
            });
            if wrap_toggle {
                tab.word_wrap = wrap_next;
                tab.wrap_rows_cache.clear();
                cfg_dirty_after = true;
            }
            if sql_toggle {
                // tulis balik ke self melalui thread-local; self masih
                // dipinjam tab di dalam closure — di-apply setelah panel.
                SQL_PENDING.with(|c| *c.borrow_mut() = Some((cur_idx, sql_next)));
            }
            if open_folder {
                show_in_explorer(&tab.doc.path, &mut tab.doc.status, lang);
            }
            if open_ext {
                open_in_default_app(&tab.doc.path, &mut tab.doc.status, lang);
            }
            if copy_full_path {
                ctx.copy_text(tab.doc.path.display().to_string());
                tab.doc.status = lang.tr("Path penuh disalin.").to_string();
            }
            let _ = sql_cols_enabled;
        });
        // Terapkan sql toggle yang dijendela di atas (self bebas pinjam kini).
        if let Some((idx, v)) = SQL_PENDING.with(|c| c.borrow_mut().take()) {
            let _ = idx;
            self.sql_cols_enabled = v;
            self.cfg_dirty = true;
        }
        if cfg_dirty_after {
            self.cfg_dirty = true;
        }
        if font_step != 0 {
            self.set_log_font(ctx, cur_log_font + font_step as f32);
        }
        if session_after {
            self.session_dirty = true;
        }
    }
}

/// Potongan layout viewport terakhir — dipakai tes regresi anti-tabrak
/// (tes tidak bisa membaca rect dari dalam closure panel, jadi panel
/// menyalinnya ke sini setiap frame). Field hanya dibaca dari `#[cfg(test)]`,
/// jadi build rilis boleh diizinkan tidak membacanya.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) struct VpLayout {
    pub panel: egui::Rect,
    pub list: egui::Rect,
    pub hbar: egui::Rect,
    pub qf: egui::Rect,
    pub action: egui::Rect,
    pub ind: egui::Rect,
    pub visible: u64,
}

thread_local! {
    static VP_LAYOUT: std::cell::RefCell<Option<VpLayout>> =
        const { std::cell::RefCell::new(None) };
    /// Tinggi baris riil (ukuran font + jarak antar baris) yang terukur
    /// `vertical_rows`. `row_h()` hanya perkiraan sehingga memakainya
    /// langsung membuat jumlah baris melebihi tinggi daftar dan baris
    /// meluber menimpa lajur geser. Dibaca sebelum menggambar, ditulis
    /// sesudahnya — satu frame tertinggal (arahnya selalu konvergen).
    static ROW_PITCH: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    /// Ctrl+wheel accumulator for log font steps (40 units = 1 pt).
    static FONT_WHEEL_ACC: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

thread_local! {
    /// Sql-toggle pending dari dalam closure panel (dipakai sekali per frame).
    static SQL_PENDING: std::cell::RefCell<Option<(usize, bool)>> =
        const { std::cell::RefCell::new(None) };
}

/// Fixed column width (chars) for a format field; None = not a column
/// (the message-like field renders last, unconstrained).
fn format_col_width(name: &str) -> Option<usize> {
    Some(match name {
        "ts" => 23,
        "level" => 5,
        "thread" => 16,
        "logger" => 24,
        "ip" => 15,
        "method" => 6,
        "status" => 3,
        "bytes" => 7,
        "host" => 12,
        "app" => 12,
        "pid" => 6,
        "tid" => 4,
        "msgid" => 8,
        _ => return None,
    })
}

/// Render the non-message fields of a parsed record as aligned, colored
/// columns (long values keep their TAIL, e.g. the class of a logger).
fn render_format_columns(ui: &mut egui::Ui, rec: &[(&'static str, &str)], dark: bool) {
    for (k, v) in rec {
        let Some(w) = format_col_width(k) else { continue };
        let n = v.chars().count();
        let shown: String = if n > w {
            std::iter::once('…').chain(v.chars().skip(n - (w - 1))).collect()
        } else {
            format!("{:<w$}", v, w = w)
        };
        let color = match *k {
            "ts" => viewer::time_color(dark),
            "level" => viewer::color_for_theme(viewer::classify(v), dark),
            "status" if v.starts_with('5') => egui::Color32::from_rgb(235, 80, 80),
            "status" if v.starts_with('4') => egui::Color32::from_rgb(230, 170, 40),
            "status" => egui::Color32::from_rgb(60, 200, 120),
            "thread" | "host" | "ip" => egui::Color32::from_rgb(180, 150, 220),
            "logger" | "app" | "method" => egui::Color32::from_rgb(100, 180, 240),
            _ => viewer::gutter_color(dark),
        };
        ui.add(egui::Label::new(egui::RichText::new(shown).monospace().color(color)).selectable(false));
    }
}

/// Editor-style drag selection, resolved once per frame against the row
/// under the pointer (not the row that owns the egui drag):
/// - same line as the origin  -> character portion of that line;
/// - another line             -> line range with partial first/last line
///   (`sel_cols`), so a multi-line INSERT block copies exactly;
/// - pointer above/below the list -> auto-scroll one row per frame and
///   extend to the edge row (blocks longer than the screen).
fn resolve_drag_selection(
    ctx: &egui::Context,
    tab: &mut crate::app::tab::TabState,
    rows: &[(u64, egui::Rect, egui::Rect, String)],
    wrap_width: Option<f32>,
) {
    let Some((o_line, o_col)) = tab.drag_origin else { return };
    let (down, pos) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.interact_pos()));
    if !down {
        tab.drag_origin = None;
        return;
    }
    let (Some(pos), Some(first), Some(last)) = (pos, rows.first(), rows.last()) else { return };
    // Drag threshold: the press alone must not wipe a click selection.
    if let Some(o) = ctx.input(|i| i.pointer.press_origin())
        && (pos - o).length() < 3.0 {
            return;
        }
    let col_in = |p: egui::Pos2, text_rect: egui::Rect, disp: &str| -> u32 {
        let fid = viewer::mono_font_id(ctx);
        let line_wrap = wrap_width.map(|_| text_rect.width().max(60.0));
        viewer::pos_to_col(ctx, &fid, disp, p - text_rect.min, line_wrap)
    };
    let (t_line, t_col) = if pos.y < first.1.top() {
        // Above the list: scroll up, select to the start of the top row.
        tab.top_row = tab.top_row.saturating_sub(1);
        tab.doc.stick_bottom = false;
        ctx.request_repaint();
        (first.0, 0)
    } else if pos.y > last.1.bottom() {
        let total = tab.total_view_rows();
        if tab.top_row + 1 < total {
            tab.top_row += 1;
        }
        ctx.request_repaint();
        (last.0, u32::MAX)
    } else {
        match rows.iter().find(|r| r.1.y_range().contains(pos.y)) {
            Some((ln, _, trect, disp)) => (*ln, col_in(pos, *trect, disp)),
            None => return, // in the spacing between two rows
        }
    };
    if t_line == o_line {
        if t_col != o_col {
            tab.sel_portion = Some((o_line, o_col.min(t_col), o_col.max(t_col)));
            tab.sel_anchor = Some(o_line);
            tab.sel_active = Some(o_line);
            tab.sel_cols = None;
            tab.sel_extra.clear();
            tab.selected_line = o_line;
        }
        return;
    }
    tab.sel_portion = None;
    tab.sel_extra.clear();
    tab.sel_anchor = Some(o_line);
    tab.sel_active = Some(t_line);
    tab.sel_cols = Some((o_col, t_col));
    tab.selected_line = t_line;
}

/// Copy the current selection (block / multi / portion; current line when
/// nothing is blocked) and report how many lines went to the clipboard.
fn copy_selection(tab: &mut crate::app::tab::TabState, ctx: &egui::Context, lang: crate::i18n::Lang) {
    match tab.sel_copy_text() {
        Ok(s) => {
            let n = s.split('\n').count() as u64;
            ctx.copy_text(s);
            tab.doc.status = lang.f1("{} baris disalin ke papan klip.", format_count(n));
        }
        Err(e) => tab.doc.status = lang.tr_status(&e),
    }
}

/// Ctrl+S / menu: save the selection (no clipboard cap) via a file dialog.
fn save_selection_dialog(tab: &mut crate::app::tab::TabState, lang: crate::i18n::Lang) {
    let Some(p) = rfd::FileDialog::new().set_file_name("asislog-seleksi.txt").save_file() else {
        return;
    };
    match tab.sel_save_to_file(&p) {
        Ok((n, bytes)) => {
            tab.doc.status = lang.f3(
                "Seleksi disimpan: {} baris ({}) ke {}.",
                format_count(n),
                format_size(bytes),
                p.display(),
            );
        }
        Err(e) => tab.doc.status = lang.tr_status(&e),
    }
}

/// Render daftar baris vertikal di dalam viewport (dipakai wrap & geser).
/// P0-2: klik = seleksi, drag = rentang, double-click = pilih kata;
/// P1-12: baris di luar cakupan pencarian dirender redup.
/// Mengembalikan `(lebar konten terukur, tinggi-pitch baris riil)`.
/// Lebar dipakai underpinning lajur geser mendatar (thumb-nya); pitch
/// (tinggi baris + jarak antar baris) dipakai frame BERIKUTNYA untuk
/// menghitung `visible` — `row_h()` hanya perkiraan sehingga memakainya
/// langsung membuat baris meluber menimpa lajur geser.
#[allow(clippy::too_many_arguments)]
#[must_use]
fn vertical_rows(
    ui: &mut egui::Ui,
    tab: &mut crate::app::tab::TabState,
    rows: &[(u64, u64, String)],
    cur_hit_line: Option<u64>,
    digits: usize,
    dark: bool,
    rules: &[viewer::CompiledRule],
    sql_cols: bool,
    lang: crate::i18n::Lang,
    scope: Option<(u64, u64)>,
    wrap_width: Option<f32>,
    syntax_lang: crate::engine::langdet::SourceLang,
) -> (f32, f32, u64) {
    let ctx = ui.ctx().clone();
    let mut max_right = 0.0f32;
    // Rows touch (no item spacing): selection blocks have no gaps; the
    // frame's 1px vertical margin keeps lines readable.
    let spacing_y = 0.0f32;
    let mut row_pitch = 0.0f32;
    // Rows whose bottom lies inside the clip rect (fully visible).
    let clip_bottom = ui.clip_rect().bottom();
    let mut fit_rows = 0u64;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = spacing_y;
        // AsisLog owns selection (by LINE NUMBER). egui's built-in label
        // text selection is keyed by widget position on screen, so it
        // stayed glued to the screen rows while the log scrolled beneath
        // it ("block ikut pindah"). Off for every label in the viewport.
        ui.style_mut().interaction.selectable_labels = false;
        let hover_old = tab.hover_line;
        let mut hover_new = None;
        // (line, row rect, text rect, displayed text) for drag resolution.
        let mut row_geo: Vec<(u64, egui::Rect, egui::Rect, String)> = Vec::with_capacity(rows.len());
        // Columnizer: detected format (record lines split into columns;
        // continuation lines such as stack traces render as plain text).
        let col_fmt: Option<&'static crate::engine::formats::LogFormat> = if tab.col_view {
            tab.log_format_idx().map(|i| &crate::engine::formats::FORMATS[i])
        } else {
            None
        };
        for (_r, ln, txt) in rows {
            let ln = *ln;
            let disp = tab.display_cached(ln, txt);
            let kind = viewer::classify(&disp);
            let is_current = Some(ln) == cur_hit_line;
            let in_sel = tab.sel_contains(ln);
            // Editor-style multi-line drag: first/last line partially
            // selected (from/to the drag columns), middle lines full.
            let stream_part = tab.sel_stream_cols(ln);
            let has_portion = stream_part.is_some()
                || tab.sel_portion.map(|(l, cs, ce)| l == ln && cs != ce).unwrap_or(false);
            let portion_arg = if let Some(p) = stream_part {
                Some(p)
            } else if has_portion {
                tab.sel_portion.map(|(_, cs, ce)| (cs, ce))
            } else {
                None
            };
            let is_sel = !has_portion && (in_sel || (!is_current && ln == tab.selected_line));
            // A selected (blocked) line paints the SAME strong color as a
            // partial text selection, across the full row width, with no
            // gap between rows: a multi-line block reads as one block.
            // The block WINS over the current-search-hit color: a hit line
            // inside the block used to show the hit color, so the block
            // looked broken and that line looked "not selected".
            let is_block = in_sel && !has_portion;
            // P1-12: di luar cakupan pencarian = redup ekstra.
            let out_scope = scope.map(|(a, b)| ln < a || ln > b).unwrap_or(false);
            let bg = if is_block {
                viewer::bg_for_block(dark)
            } else if is_current {
                viewer::bg_for_current_match_theme(dark)
            } else if is_sel {
                viewer::bg_for_selection(dark)
            } else if Some(ln) == tab.hover_line {
                viewer::bg_for_hover(dark)
            } else {
                egui::Color32::TRANSPARENT
            };
            let full_w = ui.available_width();
            // Whole row senses click/drag BEHIND the gutter/text widgets:
            // the empty space right of a short line used to ignore clicks,
            // so Shift+klik / drag there did nothing ("tidak bisa block").
            let row_scope = ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click_and_drag()), |ui| {
            egui::Frame::new().fill(bg).inner_margin(egui::Margin::symmetric(0, 1)).show(ui, |ui| {
                ui.set_min_width(full_w);
                ui.horizontal(|ui| {
                    // Gutter: nomor asli + penanda ("*" ASCII, anti-tofu).
                    let mark_col = tab.doc.bookmarks.iter().find(|b| b.line == ln).map(|b| b.color);
                    let gutter = format!(
                        "{} {:>w$}",
                        if mark_col.is_some() { "*" } else { " " },
                        ln,
                        w = digits
                    );
                    let gcolor = match mark_col {
                        Some(c) => mark_color(c, dark),
                        None => viewer::gutter_color(dark),
                    };
                    let g = ui.add(
                        egui::Label::new(egui::RichText::new(gutter).monospace().color(gcolor))
                            .selectable(false)
                            .sense(egui::Sense::click()),
                    );
                    ui.separator();
                    // Teks: click = pilih, drag = rentang/sebagian, dblclick = kata.
                    let row_matches = tab.match_spans(&disp);
                    let rec = col_fmt.and_then(|f| f.parse(&disp));
                    let t = viewer::with_row_matches(row_matches, || if let Some(rec) = rec {
                        let msg = rec.iter().find(|(k, _)| *k == "msg" || *k == "path").map(|x| x.1).unwrap_or("");
                        render_format_columns(ui, &rec, dark);
                        let line_wrap = wrap_width.map(|_| (ui.available_width() - 8.0).max(60.0));
                        let spans = tab.match_spans(msg);
                        viewer::with_row_matches(spans, || {
                            viewer::render_log_line_syntax(ui, msg, viewer::classify(msg), dark, rules, is_sel, line_wrap, None, syntax_lang)
                        })
                    } else if sql_cols {
                        if let Some(cols) = crate::engine::sqlcols::parse_sql_cols(&disp) {
                            ui.label(
                                egui::RichText::new(cols.timestamp)
                                    .monospace()
                                    .color(egui::Color32::from_rgb(100, 180, 240)),
                            );
                            ui.separator();
                            ui.label(
                                egui::RichText::new(cols.session)
                                    .monospace()
                                    .color(egui::Color32::from_rgb(180, 150, 220)),
                            );
                            ui.separator();
                            let act_color = if cols.action == "ERROR" || cols.action == "ROLLBACK" {
                                egui::Color32::from_rgb(240, 80, 80)
                            } else if cols.action == "COMMIT" || cols.action == "CHECKPOINT" {
                                egui::Color32::from_rgb(60, 200, 120)
                            } else {
                                egui::Color32::from_rgb(240, 190, 60)
                            };
                            ui.label(
                                egui::RichText::new(cols.action)
                                    .strong()
                                    .monospace()
                                    .color(act_color),
                            );
                            ui.separator();
                            let line_wrap = wrap_width.map(|_| (ui.available_width() - 8.0).max(60.0));
                            let q_spans = tab.match_spans(cols.query);
                            viewer::with_row_matches(q_spans, || {
                                viewer::render_log_line_syntax(ui, cols.query, kind, dark, rules, is_sel, line_wrap, portion_arg, syntax_lang)
                            })
                        } else {
                            let line_wrap = wrap_width.map(|_| (ui.available_width() - 8.0).max(60.0));
                            viewer::render_log_line_syntax(ui, &disp, kind, dark, rules, is_sel, line_wrap, portion_arg, syntax_lang)
                        }
                    } else {
                        let line_wrap = wrap_width.map(|_| (ui.available_width() - 8.0).max(60.0));
                        viewer::render_log_line_syntax(ui, &disp, kind, dark, rules, is_sel, line_wrap, portion_arg, syntax_lang)
                    });
                    // P1-12 tanda visual kecil di gutter bila di luar cakupan.
                    if out_scope {
                        ui.painter().circle_filled(
                            g.rect.right_top() + egui::vec2(-4.0, 4.0),
                            2.0,
                            viewer::out_of_scope_color(dark),
                        );
                    }
                    RowResp { g, t }
                })
                .inner
            })
            });
            let row_bg = row_scope.response;
            let frame_resp = row_scope.inner;
            // Single-line pitch = the SMALLEST row (a tall wrapped first row
            // used to shrink `visible` and leave the pane half empty).
            let hrow = frame_resp.response.rect.height();
            if row_pitch <= 0.0 || (hrow > 0.0 && hrow < row_pitch) {
                row_pitch = hrow;
            }
            if frame_resp.response.rect.bottom() <= clip_bottom + 0.5 {
                fit_rows += 1;
            }
            let rr = frame_resp.inner;
            // --- interaksi seleksi (P0-2: klik / Shift+klik / Ctrl+klik multi / drag) ---
            let shift = ctx.input(|i| i.modifiers.shift);
            let ctrl = ctx.input(|i| i.modifiers.ctrl);
            // Kolom teks di posisi kursor (batas baris bila teks di luar jangkauan).
            let col_at = |pos: egui::Pos2, rect: egui::Rect| -> u32 {
                let fid = viewer::mono_font_id(&ctx);
                let line_wrap = wrap_width.map(|_| rect.width().max(60.0));
                viewer::pos_to_col(&ctx, &fid, &disp, pos - rect.min, line_wrap)
            };
            // Click/drag on the empty part of the row acts like the text.
            let tr: &egui::Response = if !rr.t.clicked() && !rr.t.drag_started()
                && (row_bg.clicked() || row_bg.drag_started())
            {
                &row_bg
            } else {
                &rr.t
            };
            if rr.g.clicked() && shift && !ctrl {
                // Shift+klik nomor baris = perluas blok (konvensi editor).
                tab.sel_extend(ln);
                tab.dbl_click_at = None;
            } else if rr.g.clicked() {
                // Gutter = toggle penanda (perilaku lama).
                tab.doc.toggle_bookmark(ln);
                tab.selected_line = ln;
                tab.marks_dirty = true;
                tab.refresh_mode_map();
                tab.sel_clear();
                tab.dbl_click_at = None;
            } else if tr.drag_started() && !ctrl {
                // Drag origin (line + char column). The drag itself is
                // resolved after the loop against WHICHEVER row is under
                // the pointer: egui keeps routing drag events to the row
                // where the press began and other rows never report
                // `hovered` mid-drag, so per-row handling could only ever
                // select inside one line.
                let origin = ctx.input(|i| i.pointer.press_origin()).or(tr.interact_pointer_pos());
                if let Some(o) = origin {
                    tab.drag_origin = Some((ln, col_at(o, rr.t.rect)));
                }
            } else if tr.clicked() {
                // Klik ganda dideteksi sendiri (baris sama, < 450 ms).
                // Berguna pada file raksasa: frame lambat membuat dua klik
                // coalesce ke satu frame sehingga `double_clicked()` egui
                // selalu false dan klik-ganda hilang.
                let now = Instant::now();
                let is_dbl = tab.dbl_click_line == ln
                    && tab
                        .dbl_click_at
                        .is_some_and(|t| now.duration_since(t) < Duration::from_millis(450));
                tab.dbl_click_line = ln;
                tab.dbl_click_at = if is_dbl { None } else { Some(now) };
                if is_dbl {
                    if let Some(pos) = tr.interact_pointer_pos() {
                        tab.sel_word_at(ln, col_at(pos, rr.t.rect));
                    }
                } else if ctrl && !shift {
                    // Ctrl+klik: toggle non-kontigu (klogg multi-select).
                    tab.sel_toggle(ln);
                } else if shift {
                    // Shift+klik: perluas seleksi dari anchor.
                    tab.sel_extend(ln);
                } else {
                    tab.sel_start(ln, false);
                }
            }
            // Klik kanan: menu Salin. Right-click outside the block moves
            // the selection to that line (editor convention); inside keeps it.
            let any_secondary = rr.t.secondary_clicked() || rr.g.secondary_clicked() || row_bg.secondary_clicked();
            if any_secondary {
                let in_portion = tab.sel_portion.is_some_and(|(l, _, _)| l == ln);
                if !tab.sel_contains(ln) && !in_portion {
                    tab.sel_start(ln, false);
                }
            }
            let menu_resp = rr.t.union(rr.g.clone()).union(row_bg.clone());
            menu_resp.context_menu(|ui| {
                let n_sel = if tab.sel_has_any() { tab.sel_line_count().max(1) } else { 0 };
                if ui
                    .add_enabled(n_sel > 0, egui::Button::new(lang.f1("Salin seleksi ({} baris) — Ctrl+C", format_count(n_sel))))
                    .clicked()
                {
                    copy_selection(tab, &ctx, lang);
                    ui.close();
                }
                if ui.button(lang.tr("Salin baris ini")).clicked() {
                    match tab.doc.copy_range_text(ln, ln) {
                        Ok(mut s) => {
                            if s.ends_with('\n') {
                                s.pop();
                            }
                            ctx.copy_text(s);
                            tab.doc.status = lang.tr("Baris disalin ke papan klip.").to_string();
                        }
                        Err(e) => tab.doc.status = lang.tr_status(&e),
                    }
                    ui.close();
                }
                if ui.button(lang.tr("Simpan seleksi ke file… (Ctrl+S)")).clicked() {
                    ui.close();
                    save_selection_dialog(tab, lang);
                }
                ui.separator();
                if ui.button(lang.tr("Pilih semua (Ctrl+A)")).clicked() {
                    let total = if tab.doc.index.complete {
                        tab.doc.index.total_lines
                    } else {
                        tab.doc.line_count_estimate()
                    };
                    tab.sel_clear();
                    tab.sel_anchor = Some(1);
                    tab.sel_active = Some(total.max(1));
                    ui.close();
                }
                if ui.add_enabled(tab.sel_has_any(), egui::Button::new(lang.tr("Batalkan seleksi (Esc)"))).clicked() {
                    tab.sel_clear();
                    ui.close();
                }
            });
            row_geo.push((ln, frame_resp.response.rect, rr.t.rect, disp.clone()));
            if rr.g.hovered() || rr.t.hovered() || row_bg.hovered() {
                hover_new = Some(ln);
            }
            max_right = max_right.max(rr.t.rect.right()).max(rr.g.rect.right());
            let _ = lang;
        }
        resolve_drag_selection(&ctx, tab, &row_geo, wrap_width);
        tab.hover_line = hover_new;
        if hover_new != hover_old {
            ctx.request_repaint();
        }
    });
    let pitch = if row_pitch > 0.0 { row_pitch + spacing_y } else { 0.0 };
    (max_right, pitch, fit_rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Headless GUI harness: real app + real file, synthetic input.
    /// Catches wiring bugs (focus gates, hover rects, repaint) that pure
    /// engine tests cannot see.
    struct Harness {
        ctx: egui::Context,
        app: AsisLogApp,
        frame: eframe::Frame,
        _env: Option<std::sync::MutexGuard<'static, ()>>,
        _cfg_dir: tempfile::TempDir,
        _log_dir: tempfile::TempDir,
        old_appdata: Option<String>,
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Harness {
        fn open(lines: usize) -> Self {
            Self::open_with(lines, &|i| format!("2026-09-16 INFO scrolltest id={:05}", i))
        }

        fn open_with(lines: usize, fmt_line: &dyn Fn(u32) -> String) -> Self {
            // Serialize env-sensitive setup (APPDATA override is global).
            let env_guard: std::sync::MutexGuard<'static, ()> =
                ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
            let cfg_dir = tempfile::tempdir().unwrap();
            let old_appdata = std::env::var("APPDATA").ok();
            // SAFETY (all `unsafe` env calls in this harness): env mutation is
            // test-only and serialized across harness tests by ENV_LOCK.
            // Rust's own env accessors are serialized by std's internal env
            // lock (and SetEnvironmentVariableW is thread-safe on Windows);
            // no FFI code reads these variables concurrently. Edition 2024
            // marks set_var/remove_var unsafe for exactly that FFI case.
            unsafe { std::env::set_var("APPDATA", cfg_dir.path()) };
            let log_dir = tempfile::tempdir().unwrap();
            let log = log_dir.path().join("scroll.log");
            {
                use std::io::Write as _;
                let mut f = std::fs::File::create(&log).unwrap();
                for i in 0..lines as u32 {
                    writeln!(f, "{}", fmt_line(i)).unwrap();
                }
            }
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            // AsisLogApp::new applies the (global) search limits from config:
            // serialize with tests that temporarily shrink them.
            let mut app = {
                let _lg = crate::engine::search::limits_guard();
                AsisLogApp::new(&cc)
            };
            let frame = eframe::Frame::_new_kittest();
            app.open_file(log);
            assert_eq!(app.tabs.len(), 1, "log must open as one tab");
            let mut h = Self {
                ctx,
                app,
                frame,
                _env: Some(env_guard),
                _cfg_dir: cfg_dir,
                _log_dir: log_dir,
                old_appdata,
            };
            // Pump frames until the background indexer finishes.
            for _ in 0..600 {
                h.frame_no_input();
                if h.app.tabs[0].doc.index.complete {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                h.app.tabs[0].doc.index.complete,
                "indexer must finish headless"
            );
            assert_eq!(h.app.tabs[0].total_view_rows(), lines as u64);
            h
        }

        fn screen() -> egui::Rect {
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 800.0))
        }

        fn frame_no_input(&mut self) {
            let raw = egui::RawInput {
                screen_rect: Some(Self::screen()),
                ..Default::default()
            };
            self.ctx.run_ui(raw, |ui| {
                { let c = ui.ctx().clone(); eframe::App::logic(&mut self.app, &c, &mut self.frame); eframe::App::ui(&mut self.app, ui, &mut self.frame) };
            })
            .drop_without_applying_deltas();
        }

        fn frame_events(&mut self, events: Vec<egui::Event>) {
            let raw = egui::RawInput {
                screen_rect: Some(Self::screen()),
                events,
                ..Default::default()
            };
            self.ctx.run_ui(raw, |ui| {
                { let c = ui.ctx().clone(); eframe::App::logic(&mut self.app, &c, &mut self.frame); eframe::App::ui(&mut self.app, ui, &mut self.frame) };
            })
            .drop_without_applying_deltas();
        }

        fn hover_list(&mut self) {
            // Pointer over the log list (center of the window lands in
            // the viewport once toolbar/search/panels take their space).
            self.frame_events(vec![egui::Event::PointerMoved(egui::pos2(600.0, 400.0))]);
        }

        /// Single click on a log line. x=120 is inside the text label of
        /// the fixture line ("2026-09-16 INFO scrolltest id=00000") and past
        /// the gutter; y=400 is mid-viewport.
        fn click_line(&mut self) {
            let p = egui::pos2(120.0, 400.0);
            self.frame_events(vec![egui::Event::PointerMoved(p)]);
            self.frame_events(vec![egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }]);
            self.frame_events(vec![egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }]);
        }

        /// Press Ctrl+C the way the real window delivers it: egui-winit
        /// turns Ctrl+C into `Event::Copy` (no Key::C). Returns the text the
        /// app put on the clipboard this frame, if any.
        fn ctrl_c(&mut self) -> Option<String> {
            let raw = egui::RawInput {
                screen_rect: Some(Self::screen()),
                // Press Ctrl, copy, release Ctrl: in egui 0.38 modifier state
                // persists across frames until the next ModifiersChanged.
                events: vec![
                    egui::Event::ModifiersChanged(egui::Modifiers::CTRL),
                    egui::Event::Copy,
                    egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                ],
                ..Default::default()
            };
            let mut out = self.ctx.run_ui(raw, |ui| {
                { let c = ui.ctx().clone(); eframe::App::logic(&mut self.app, &c, &mut self.frame); eframe::App::ui(&mut self.app, ui, &mut self.frame) };
            });
            // egui 0.38 asserts texture deltas are handled (no GPU here).
            out.textures_delta.clear();
            out.platform_output.commands.into_iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s),
                _ => None,
            })
        }

        /// Press, move in steps (past the drag threshold), release.
        fn drag(&mut self, t0: f64, p0: egui::Pos2, p1: egui::Pos2) {
            let mut t = t0;
            self.frame_at(t, vec![egui::Event::PointerMoved(p0)]);
            t += 0.02;
            self.frame_at(
                t,
                vec![egui::Event::PointerButton {
                    pos: p0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                }],
            );
            for step in 1..=8 {
                t += 0.02;
                self.frame_at(t, vec![egui::Event::PointerMoved(p0 + (p1 - p0) * (step as f32 / 8.0))]);
            }
            t += 0.02;
            self.frame_at(
                t,
                vec![egui::Event::PointerButton {
                    pos: p1,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
            );
        }

        /// Frame with an explicit clock so egui's double-click window is
        /// exercised deterministically (headless frames run back-to-back).
        fn frame_at(&mut self, time: f64, events: Vec<egui::Event>) {
            let raw = egui::RawInput {
                screen_rect: Some(Self::screen()),
                predicted_dt: 0.016,
                time: Some(time),
                events,
                ..Default::default()
            };
            self.ctx.run_ui(raw, |ui| {
                { let c = ui.ctx().clone(); eframe::App::logic(&mut self.app, &c, &mut self.frame); eframe::App::ui(&mut self.app, ui, &mut self.frame) };
            })
            .drop_without_applying_deltas();
        }

        /// Double click = two single clicks on the same line, ~120 ms apart
        /// (inside egui's double-click window). Guards the regression where
        /// a nested horizontal ScrollArea swallowed the gesture, breaking
        /// word selection and partial-text drag.
        fn double_click_line(&mut self) {
            let p = egui::pos2(120.0, 400.0);
            let press = egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            };
            let release = egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            };
            let mut t = 100.0f64;
            self.frame_at(t, vec![egui::Event::PointerMoved(p)]);
            t += 0.02;
            self.frame_at(t, vec![press.clone()]);
            t += 0.02;
            self.frame_at(t, vec![release.clone()]);
            t += 0.12;
            self.frame_at(t, vec![egui::Event::PointerMoved(p)]);
            t += 0.02;
            self.frame_at(t, vec![press]);
            t += 0.02;
            self.frame_at(t, vec![release]);
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            if let Some(v) = self.old_appdata.take() {
                unsafe { std::env::set_var("APPDATA", v) };
            } else {
                unsafe { std::env::remove_var("APPDATA") };
            }
        }
    }

    impl Harness {
        fn vbar(&self) -> egui::Rect {
            self.ctx
                .data(|d| d.get_temp::<egui::Rect>(crate::ui::vscroll::rect_id()))
                .expect("scrollbar drawn")
        }

        /// Press at `p` at time `t`, keep it held for `hold` seconds (frames
        /// every 16 ms), release. Returns the time after release.
        fn press_hold(&mut self, t: f64, p: egui::Pos2, hold: f64) -> f64 {
            let mut t = t;
            self.frame_at(t, vec![egui::Event::PointerMoved(p)]);
            t += 0.016;
            self.frame_at(t, vec![egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }]);
            let end = t + hold;
            while t < end {
                t += 0.016;
                self.frame_at(t, vec![]);
            }
            t += 0.016;
            self.frame_at(t, vec![egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }]);
            t + 0.016
        }
    }

    #[test]
    fn headless_scrollbar_arrows_step_lines_and_track_pages() {
        use crate::ui::vscroll::ARROW_H;
        let mut h = Harness::open(100_000);
        let bar = h.vbar();
        let x = bar.center().x;
        // Down arrow, quick click: exactly one line.
        let t = h.press_hold(10.0, egui::pos2(x, bar.bottom() - ARROW_H / 2.0), 0.0);
        assert_eq!(h.app.tabs[0].top_row, 1, "arrow click = 1 line");
        // Up arrow: back to 0.
        let t = h.press_hold(t, egui::pos2(x, bar.top() + ARROW_H / 2.0), 0.0);
        assert_eq!(h.app.tabs[0].top_row, 0);
        // Track below the thumb: one page, NOT a proportional jump.
        let visible = h.app.tabs[0].last_visible;
        let t = h.press_hold(t, egui::pos2(x, bar.center().y), 0.0);
        let after = h.app.tabs[0].top_row;
        assert!(after > 0 && after <= visible, "track click = 1 page, got {after} (page {visible})");
        // Holding the down arrow repeats (several lines, far from a jump).
        let before = h.app.tabs[0].top_row;
        let _ = h.press_hold(t, egui::pos2(x, bar.bottom() - ARROW_H / 2.0), 0.6);
        let moved = h.app.tabs[0].top_row - before;
        assert!((3..200).contains(&moved), "held arrow repeats line by line, moved {moved}");
    }

    /// eframe 0.38 runs ONLY `App::logic` while the window is minimized or
    /// fully covered. Background work must still advance there: a search
    /// started before hiding has to finish with no `ui` pass at all.
    #[test]
    fn hidden_window_logic_keeps_background_work_going() {
        let mut h = Harness::open(20_000);
        h.app.tabs[0].search_text = "id=1234".to_string();
        h.app.tabs[0].debounce_at = Some(std::time::Instant::now());
        for _ in 0..400 {
            let raw = egui::RawInput { screen_rect: Some(Harness::screen()), ..Default::default() };
            let out = h.ctx.run_logic(&raw, |ctx| eframe::App::logic(&mut h.app, ctx, &mut h.frame));
            drop(out);
            let t = &h.app.tabs[0];
            if t.debounce_at.is_none() && !t.doc.search_in_progress && !t.doc.hits.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let t = &h.app.tabs[0];
        assert!(t.debounce_at.is_none(), "debounced search must start from logic()");
        assert!(!t.doc.search_in_progress, "search must finish without any ui pass");
        // Lines are `id={:05}`: "id=1234" matches id=12340..=12349 only.
        assert_eq!(t.doc.hits.len(), 10);
    }

    /// Dragging the thumb over a file where long lines are rare (a SQL dump:
    /// short `go` / comment lines, an occasional huge VALUES line) must keep
    /// the layout still: the visible row count may not flip while the
    /// horizontal lane would appear/disappear (that was the stutter with
    /// wrap off). Prints frame cost for manual profiling (--nocapture).
    #[test]
    fn headless_thumb_drag_layout_stays_stable() {
        for wrap in [false, true] {
            let mut h = Harness::open_with(20_000, &|i| {
                if i % 97 == 0 {
                    format!("VALUES ('{}', {})", i, "x".repeat(3000))
                } else if i % 3 == 0 {
                    "go".to_string()
                } else {
                    format!("--UPDATE-1011-{:09} short", i)
                }
            });
            h.app.tabs[0].word_wrap = wrap;
            h.frame_no_input();
            h.frame_no_input();
            let bar = h.vbar();
            let x = bar.center().x;
            let g = crate::ui::vscroll::geometry(bar, 0, h.app.tabs[0].total_view_rows(), h.app.tabs[0].last_visible);
            let p0 = g.thumb.center();
            let mut t = 1000.0;
            h.frame_at(t, vec![egui::Event::PointerMoved(p0)]);
            t += 0.016;
            h.frame_at(t, vec![egui::Event::PointerButton { pos: p0, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            let mut vis = std::collections::BTreeMap::new();
            let mut slow = 0.0f64;
            let mut tot = 0.0f64;
            let mut tops = Vec::new();
            let mut verts = 0usize;
            for step in 1..=60 {
                t += 0.016;
                let y = p0.y + step as f32 * 2.0;
                let st = std::time::Instant::now();
                let raw = egui::RawInput {
                    screen_rect: Some(Harness::screen()),
                    predicted_dt: 0.016,
                    time: Some(t),
                    events: vec![egui::Event::PointerMoved(egui::pos2(x, y))],
                    ..Default::default()
                };
                let mut out = h.ctx.run_ui(raw, |ui| { let c = ui.ctx().clone(); eframe::App::logic(&mut h.app, &c, &mut h.frame); eframe::App::ui(&mut h.app, ui, &mut h.frame) });
                let prims = h.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
                out.textures_delta.clear();
                let nv: usize = prims.iter().map(|p| match &p.primitive { egui::epaint::Primitive::Mesh(m) => m.vertices.len(), _ => 0 }).sum();
                verts = verts.max(nv);
                let dt = st.elapsed().as_secs_f64() * 1000.0;
                tot += dt;
                slow = slow.max(dt);
                *vis.entry(h.app.tabs[0].last_visible).or_insert(0) += 1;
                tops.push(h.app.tabs[0].top_row);
            }
            let backwards = tops.windows(2).filter(|w| w[1] < w[0]).count();
            eprintln!("wrap={wrap}: avg {:.1} ms, max {:.1} ms, max vertices {}, visible-per-frame {:?}, top went backwards {} times", tot / 60.0, slow, verts, vis, backwards);
            assert_eq!(vis.len(), 1, "wrap={wrap}: visible rows changed while dragging: {vis:?}");
            assert_eq!(backwards, 0, "wrap={wrap}: thumb drag moved backwards");
        }
    }

    #[test]
    fn headless_wheel_scroll_moves_top_row() {
        let mut h = Harness::open(5000);
        assert_eq!(h.app.tabs[0].top_row, 0);
        h.hover_list();
        // Wheel down (negative y): viewport must advance.
        h.frame_events(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::default(),
        }]);
        let after = h.app.tabs[0].top_row;
        assert!(after > 0, "wheel down must move top_row, got {}", after);
        // Wheel up returns to the top.
        for _ in 0..40 {
            h.frame_events(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 120.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::default(),
            }]);
            if h.app.tabs[0].top_row == 0 {
                break;
            }
        }
        assert_eq!(h.app.tabs[0].top_row, 0);
    }

    #[test]
    fn headless_keys_scroll_viewport() {        let mut h = Harness::open(5000);
        h.hover_list();
        // PageDown jumps a screen; Home returns.
        h.frame_events(vec![egui::Event::Key {
            key: egui::Key::PageDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(
            h.app.tabs[0].top_row > 0,
            "PageDown must move top_row"
        );
        h.frame_events(vec![egui::Event::Key {
            key: egui::Key::Home,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert_eq!(h.app.tabs[0].top_row, 0, "Home must return to top");
    }

    #[test]
    fn headless_follow_up_scroll_unsticks() {
        // Follow tail pinned at the bottom: scrolling UP one row must
        // unpin and stay unpinned (the old passive re-stick ate inputs
        // that landed within 2 rows of the bottom).
        let mut h = Harness::open(5000);
        h.hover_list();
        // Pin to bottom like follow-tail does.
        {
            let tab = &mut h.app.tabs[0];
            tab.doc.follow = true;
            let total = tab.total_view_rows();
            let vis = tab.last_visible.max(10);
            tab.top_row = total.saturating_sub(vis);
            tab.doc.stick_bottom = true;
        }
        h.frame_no_input();
        let pinned = h.app.tabs[0].top_row;
        assert!(pinned > 0, "must start pinned near the end");
        // Wheel up ONE row (Point +20 -> step 1): stays inside the old
        // re-stick zone on purpose.
        h.frame_events(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 20.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::default(),
        }]);
        let moved = h.app.tabs[0].top_row;
        assert_eq!(moved + 1, pinned, "wheel up one row");
        // Idle frames: no drift (raw-only wheel, no smooth echo) and no
        // snap-back without new rows.
        h.frame_no_input();
        h.frame_no_input();
        assert_eq!(
            h.app.tabs[0].top_row, moved,
            "view must not move without input or new rows"
        );
        assert!(
            !h.app.tabs[0].doc.stick_bottom,
            "stick flag must stay cleared after manual scroll"
        );
    }

    /// Paged search: a truncated result set grows page by page with the
    /// exact grand total preserved, and un-truncates when complete.
    /// Uses a shrunken global cap (restored on drop, even on panic).
    struct PageCapGuard(#[allow(dead_code)] crate::engine::search::LimitsGuard);
    impl PageCapGuard {
        fn capped() -> Self {
            let g = crate::engine::search::limits_guard();
            crate::engine::search::set_search_limits(10_000, 0, 0);
            PageCapGuard(g)
        }
    }
    impl Drop for PageCapGuard {
        fn drop(&mut self) {
            crate::engine::search::set_search_limits(0, 0, 0);
        }
    }

    #[test]
    fn headless_search_pages_past_cap() {
        let mut h = Harness::open_with(30_000, &|i| format!("2026-09-16 ERROR page id={:05}", i));
        // NOTE: cap AFTER open — AsisLogApp::new applies config defaults
        // to the same globals.
        let _guard = PageCapGuard::capped();
        assert_eq!(crate::engine::search::effective_max_hits(), 10_000);
        // Start the search (bypass debounce like the UI does on Enter).
        h.app.tabs[0].search_text = String::from("ERROR");
        {
            let (tabs, hist) = (&mut h.app.tabs, &mut h.app.history);
            tabs[0].start_search(hist);
        }
        for _ in 0..600 {
            h.frame_no_input();
            if !h.app.tabs[0].doc.search_in_progress {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        {
            let t = &h.app.tabs[0];
            assert_eq!(t.doc.hits.len(), 10_000, "page 1 capped");
            assert!(t.doc.search_truncated);
            assert_eq!(t.search_grand_total, 30_000, "exact total kept");
        }
        // Page 2 appends; total preserved; still truncated.
        assert!(h.app.tabs[0].continue_search_page());
        for _ in 0..600 {
            h.frame_no_input();
            if !h.app.tabs[0].doc.search_in_progress {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        {
            let t = &h.app.tabs[0];
            assert_eq!(t.doc.hits.len(), 20_000, "pages append in order");
            assert_eq!(t.search_grand_total, 30_000);
            assert!(t.doc.search_truncated);
            assert_eq!(t.current_hit, Some(10_000), "jump to page start");
            assert_eq!(t.doc.hits[10_000].line, 10_001);
        }
        // Page 3 completes the set: un-truncated, cacheable.
        assert!(h.app.tabs[0].continue_search_page());
        for _ in 0..600 {
            h.frame_no_input();
            if !h.app.tabs[0].doc.search_in_progress {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        {
            let t = &h.app.tabs[0];
            assert_eq!(t.doc.hits.len(), 30_000);
            assert!(!t.doc.search_truncated, "complete set un-truncates");
        }
        assert!(!h.app.tabs[0].continue_search_page(), "nothing left");
    }

        /// Manual GUI bench (headless): open + index + first paint + search
    /// latency on a synthetic ~50 MB file. Run explicitly:
    /// cargo test --release -- --ignored gui_bench --nocapture
    /// Numbers go to BENCHMARK.md; the klogg column stays empty until
    /// someone measures the same file in its GUI (see protocol there).
    #[test]
    #[ignore]
    fn gui_bench_open_and_search() {
        use std::io::Write as _;
        let mut h = Harness::open_with(1, &|_| String::from("warmup"));
        let path = h._log_dir.path().join("bench.log");
        let t0 = std::time::Instant::now();
        {
            let mut f = std::fs::File::create(&path).unwrap();
            for i in 0..1_250_000u32 {
                if i % 50 == 0 {
                    writeln!(f, "2026-09-16 ERROR bench id={:07} something failed", i).unwrap();
                } else {
                    writeln!(f, "2026-09-16 INFO bench id={:07} ok", i).unwrap();
                }
            }
            f.sync_all().unwrap();
        }
        let gen_ms = t0.elapsed().as_millis();
        let t0 = std::time::Instant::now();
        h.app.open_file(path);
        let bi = h.app.current;
        // Pump until indexed; first content frame time = first paint proxy.
        let mut first_paint_ms = 0u128;
        let mut painted = false;
        loop {
            let f0 = std::time::Instant::now();
            h.frame_no_input();
            if !painted && !h.app.tabs.is_empty() {
                first_paint_ms = f0.elapsed().as_millis();
                painted = true;
            }
            if h.app.tabs[bi].doc.index.complete {
                break;
            }
            if t0.elapsed().as_secs() > 300 {
                panic!("index too slow");
            }
        }
        let index_ms = t0.elapsed().as_millis();
        let total = h.app.tabs[bi].total_view_rows();
        // Search to completion (25k ERROR matches, under the cap).
        h.app.tabs[bi].search_text = String::from("ERROR");
        {
            let (tabs, hist) = (&mut h.app.tabs, &mut h.app.history);
            tabs[bi].start_search(hist);
        }
        let t0 = std::time::Instant::now();
        let mut first_batch_ms = 0u128;
        loop {
            h.frame_no_input();
            let t = &h.app.tabs[bi];
            if first_batch_ms == 0 && !t.doc.hits.is_empty() {
                first_batch_ms = t0.elapsed().as_millis();
            }
            if !t.doc.search_in_progress {
                break;
            }
            if t0.elapsed().as_secs() > 300 {
                panic!("search too slow");
            }
        }
        let search_ms = t0.elapsed().as_millis();
        let t = &h.app.tabs[bi];
        eprintln!(
            "[gui-bench] gen={}ms open+index={}ms first_paint={}ms rows={} \
             search_first_batch={}ms search_done={}ms hits={} truncated={}",
            gen_ms,
            index_ms,
            first_paint_ms,
            total,
            first_batch_ms,
            search_ms,
            t.doc.hits.len(),
            t.doc.search_truncated,
        );
        assert_eq!(total, 1_250_000);
        assert_eq!(t.doc.hits.len(), 25_000);
        assert!(!t.doc.search_truncated);
    }

    #[test]
    fn headless_horizontal_drag_selects_text_portion() {
        // The real user gesture for "block sebagian teks": press on a line
        // and drag sideways across it. A nested horizontal ScrollArea used
        // to swallow that drag as a scroll, so the portion selection never
        // appeared. The list must now scroll through our own offset+bar,
        // leaving the drag to the row widget.
        let mut h = Harness::open_with(200, &|i| {
            format!("2026-09-16 INFO longline{:05} {}", i, "X".repeat(600))
        });
        h.hover_list();
        let p0 = egui::pos2(120.0, 400.0);
        let p1 = egui::pos2(640.0, 400.0);
        let mut t = 200.0f64;
        h.frame_at(t, vec![egui::Event::PointerMoved(p0)]);
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
        );
        // Move in steps so the drag passes the egui drag threshold.
        for step in 1..=6 {
            t += 0.02;
            let x = p0.x + (p1.x - p0.x) * (step as f32 / 6.0);
            h.frame_at(t, vec![egui::Event::PointerMoved(egui::pos2(x, 400.0))]);
        }
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        let sel = h.app.tabs[0].sel_portion;
        assert!(
            sel.is_some(),
            "horizontal drag must select a text portion (got no portion)"
        );
        let (_ln, cs, ce) = sel.unwrap();
        assert!(ce > cs, "portion must span several characters, got {}-{}", cs, ce);
    }

    /// Copy/paste matrix through the REAL Ctrl+C path (`Event::Copy`):
    /// 1) click one line, 2) drag inside a line, 3) drag across lines,
    /// 4) Ctrl+A. Each must put exactly the blocked text on the clipboard.
    #[test]
    fn headless_copy_matrix_real_ctrl_c() {
        let mut h = Harness::open_with(300, &|i| format!("INSERT_PART_{:04} values ('{}')", i, "abcdefghij"));
        h.hover_list();

        // 1) Block one line (single click) -> whole line.
        h.click_line();
        let ln = h.app.tabs[0].selected_line;
        let want1 = h.app.tabs[0].doc.get_line_text(ln).unwrap();
        assert_eq!(h.ctrl_c().as_deref(), Some(want1.as_str()), "Ctrl+C after clicking one line");

        // 2) Block part of a line (horizontal drag) -> exactly that portion.
        h.drag(500.0, egui::pos2(150.0, 400.0), egui::pos2(330.0, 400.0));
        let (pl, cs, ce) = h.app.tabs[0].sel_portion.expect("portion selection");
        let line = h.app.tabs[0].doc.get_line_text(pl).unwrap();
        let want2: String = line.chars().skip(cs as usize).take((ce - cs) as usize).collect();
        assert!(want2.chars().count() > 3);
        assert_eq!(h.ctrl_c().as_deref(), Some(want2.as_str()), "Ctrl+C after partial drag");

        // 3) Block several lines (drag down) -> partial first, full middle,
        //    partial last, joined with newlines.
        h.drag(600.0, egui::pos2(260.0, 300.0), egui::pos2(240.0, 420.0));
        let (a, b) = (h.app.tabs[0].sel_anchor.unwrap(), h.app.tabs[0].sel_active.unwrap());
        assert!(b > a + 1, "multi-line drag spans lines {}..{}", a, b);
        let got = h.ctrl_c().expect("Ctrl+C after multi-line drag");
        let parts: Vec<&str> = got.split('\n').collect();
        assert_eq!(parts.len() as u64, b - a + 1);
        let tab = &mut h.app.tabs[0];
        assert!(tab.doc.get_line_text(a).unwrap().ends_with(parts[0]));
        for (k, p) in parts.iter().enumerate().skip(1).take(parts.len() - 2) {
            assert_eq!(*p, tab.doc.get_line_text(a + k as u64).unwrap());
        }
        assert!(tab.doc.get_line_text(b).unwrap().starts_with(parts[parts.len() - 1]));

        // 4) Ctrl+A then Ctrl+C -> every line. (Held modifiers live in
        //    Event::ModifiersChanged, as the real window reports them.)
        let raw = egui::RawInput {
            screen_rect: Some(Harness::screen()),
            events: vec![egui::Event::ModifiersChanged(egui::Modifiers::CTRL), egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        };
        h.ctx.run_ui(raw, |ui| { let c = ui.ctx().clone(); eframe::App::logic(&mut h.app, &c, &mut h.frame); eframe::App::ui(&mut h.app, ui, &mut h.frame) })
            .drop_without_applying_deltas();
        let all = h.ctrl_c().expect("Ctrl+C after Ctrl+A");
        assert_eq!(all.lines().count(), 300);
        assert!(all.starts_with("INSERT_PART_0000"));
    }

    /// Selection blocks are contiguous: rows touch (no item spacing), so a
    /// blocked range has no stripes between lines.
    #[test]
    fn headless_rows_touch_for_contiguous_blocks() {
        let mut h = Harness::open(200);
        h.hover_list();
        h.frame_no_input();
        let pitch = ROW_PITCH.with(|p| p.get());
        let fid = viewer::mono_font_id(&h.ctx);
        let text_h = h.ctx.fonts_mut(|f| f.row_height(&fid));
        // A horizontal row is at least interact_size.y tall.
        let row_h = text_h.max(h.ctx.global_style().spacing.interact_size.y);
        // Pitch = row + the 2px frame margin, with NO item spacing between rows.
        assert!((pitch - (row_h + 2.0)).abs() < 1.0, "pitch {} vs row {}", pitch, row_h);
    }

    /// Regression ("hanya bisa 1 baris yang bisa diblock"): dragging from
    /// one line down to another selects ALL lines in between, with partial
    /// first/last lines, and copies them as multi-line text (e.g. a SQL
    /// INSERT wrapped over several log lines).
    #[test]
    fn headless_drag_across_lines_selects_and_copies_block() {
        let mut h = Harness::open_with(300, &|i| format!("INSERT_PART_{:04} values ('{}')", i, "abcdefghij"));
        h.hover_list();
        let p0 = egui::pos2(260.0, 300.0);
        let p1 = egui::pos2(240.0, 400.0);
        let mut t = 400.0f64;
        h.frame_at(t, vec![egui::Event::PointerMoved(p0)]);
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
        );
        for step in 1..=8 {
            t += 0.02;
            h.frame_at(t, vec![egui::Event::PointerMoved(p0 + (p1 - p0) * (step as f32 / 8.0))]);
        }
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        let tab = &mut h.app.tabs[0];
        let (a, b) = (tab.sel_anchor.expect("anchor"), tab.sel_active.expect("active"));
        assert!(b > a + 1, "drag must span several lines, got {}..{}", a, b);
        assert!(tab.sel_cols.is_some(), "partial first/last line columns");
        let text = tab.sel_copy_text().unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len() as u64, b - a + 1, "every line of the block is copied");
        let full_a = tab.doc.get_line_text(a).unwrap();
        let full_b = tab.doc.get_line_text(b).unwrap();
        assert!(full_a.ends_with(lines[0]) && lines[0].len() < full_a.len(), "first line partial");
        assert!(full_b.starts_with(lines[lines.len() - 1]) && lines[lines.len() - 1].len() < full_b.len());
        for (k, l) in lines.iter().enumerate().skip(1).take(lines.len() - 2) {
            assert_eq!(*l, tab.doc.get_line_text(a + k as u64).unwrap(), "middle lines full");
        }
    }

    /// Regression (screenshot bug "block ikut pindah"): a drag across
    /// several rows must NOT create egui's own label text selection — that
    /// one is keyed by screen position and stayed glued to the screen rows
    /// while the log scrolled. AsisLog's selection is by line number and
    /// must stay on the same lines after scrolling.
    #[test]
    fn headless_drag_then_scroll_selection_follows_lines_not_screen() {
        let mut h = Harness::open(500);
        h.hover_list();
        let p0 = egui::pos2(200.0, 300.0);
        let p1 = egui::pos2(260.0, 420.0);
        let mut t = 300.0f64;
        h.frame_at(t, vec![egui::Event::PointerMoved(p0)]);
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
        );
        for step in 1..=6 {
            t += 0.02;
            let f = step as f32 / 6.0;
            h.frame_at(t, vec![egui::Event::PointerMoved(p0 + (p1 - p0) * f)]);
        }
        t += 0.02;
        h.frame_at(
            t,
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert!(
            !h.ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection(),
            "egui label text selection must stay off in the log view"
        );
        let before = (h.app.tabs[0].sel_anchor, h.app.tabs[0].sel_active);
        assert!(before.0.is_some(), "app selection (by line) must exist");
        // Scroll the log: the selection keeps its LINE numbers.
        for _ in 0..5 {
            t += 0.02;
            h.frame_at(
                t,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -3.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::default(),
                }],
            );
        }
        assert!(h.app.tabs[0].top_row > 0, "wheel must scroll");
        assert_eq!((h.app.tabs[0].sel_anchor, h.app.tabs[0].sel_active), before);
        assert!(!h.ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection());
    }

    #[test]
    fn headless_shift_wheel_scrolls_horizontally_only_without_wrap() {
        // Lipat ON  : teks muat lebar jendela, tak ada geser mendatar.
        // Lipat OFF : baris panjang bisa digeser (wheel horizontal / Shift+wheel).
        let mut h = Harness::open_with(200, &|i| {
            format!("2026-09-16 INFO longline{:05} {}", i, "X".repeat(600))
        });
        h.hover_list();
        // Lipat ON: geser mendatar harus diabaikan.
        h.app.tabs[0].word_wrap = true;
        h.frame_no_input();
        h.frame_events(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 240.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers {
                shift: true,
                ..Default::default()
            },
        }]);
        h.frame_no_input();
        assert_eq!(h.app.tabs[0].h_scroll, 0.0, "wrap ON must not scroll sideways");

        // Lipat OFF: wheel horizontal menggeser konten.
        h.app.tabs[0].word_wrap = false;
        h.frame_no_input();
        h.frame_events(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(-240.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::default(),
        }]);
        h.frame_no_input();
        assert!(
            h.app.tabs[0].h_scroll > 0.0,
            "wrap OFF + horizontal wheel must scroll sideways, got {}",
            h.app.tabs[0].h_scroll
        );
    }

    /// Layout yang direkam panel pada frame terakhir.
    fn vp_layout() -> VpLayout {
        VP_LAYOUT
            .with(|l| l.borrow().expect("viewport layout must be recorded every frame"))
    }

    /// Regresi utama: baris aksi, QuickFind, dan indikator posisi harus
    /// tertambat di BAWAH panel dan tak boleh pernah menimpa daftar log.
    /// (Bug asli: rect diturunkan dari `ui.max_rect()` yang setelah konten
    /// digambar ikut memuai — tombol aksi tergambar di baris log pertama
    /// dan indikator melayang di tengah layar.)
    /// With search results showing, the results panel must stay compact:
    /// the log viewport keeps at least 68% of the window (the old fixed
    /// 180 px panel + two button rows left far less on a laptop screen).
    #[test]
    fn headless_results_panel_stays_compact() {
        let mut h = Harness::open(5000);
        h.app.tabs[0].search_text = "id=01".to_string();
        h.app.tabs[0].debounce_at = Some(std::time::Instant::now());
        for _ in 0..300 {
            h.frame_no_input();
            let t = &h.app.tabs[0];
            if !t.doc.search_in_progress && !t.doc.hits.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!h.app.tabs[0].doc.hits.is_empty(), "search must produce hits");
        for _ in 0..3 {
            h.frame_no_input();
        }
        let screen_h = Harness::screen().height();
        let panel_h = vp_layout().panel.height();
        eprintln!("log viewport {panel_h:.0} px of {screen_h:.0} px window (top {:.0}, bottom {:.0}, row_h {:.1})", vp_layout().panel.top(), vp_layout().panel.bottom(), h.app.row_h());
        assert!(
            panel_h >= screen_h * 0.68,
            "results panel too tall: log viewport only {panel_h:.0} of {screen_h:.0} px"
        );
    }

    #[test]
    fn headless_bottom_bars_never_overlap_log_list() {
        let mut h = Harness::open_with(300, &|i| {
            format!("2026-09-16 INFO longline{:05} {}", i, "X".repeat(600))
        });
        h.hover_list();
        for _ in 0..3 {
            h.frame_no_input();
        }
        let l = vp_layout();

        assert!(
            l.action.top() >= l.list.bottom() - 0.5,
            "action bar {:?} must sit below the log list {:?}",
            l.action,
            l.list
        );
        assert!(
            l.action.bottom() <= l.panel.bottom() + 0.5,
            "action bar {:?} must stay inside the panel {:?}",
            l.action,
            l.panel
        );
        assert!(
            l.action.height() > 10.0,
            "action bar must have a real height, got {:?}",
            l.action
        );
        assert!(
            l.ind.top() >= l.action.top() - 0.5 && l.ind.bottom() <= l.action.bottom() + 0.5,
            "position indicator {:?} must live inside the action row {:?}",
            l.ind,
            l.action
        );
        assert!(
            l.qf.top() >= l.list.bottom() - 0.5 && l.qf.bottom() <= l.action.top() + 0.5,
            "QuickFind slot {:?} must sit between list {:?} and action {:?}",
            l.qf,
            l.list,
            l.action
        );
        // Daftar log harus mengisi panel sampai tepat di atas baris aksi
        // (hanya lajur geser horizontal yang boleh berada di antaranya) —
        // tidak menyisakan lubang kosong di tengah layar.
        assert!(
            (l.list.bottom() + l.hbar.height() - l.action.top()).abs() < 1.0,
            "log list {:?} + hbar {:?} must reach the action row {:?} (no dead gap)",
            l.list,
            l.hbar.height(),
            l.action
        );
        // Bilah geser horizontal punya slot sendiri tepat di bawah daftar
        // dan tak pernah keluar panel.
        if l.hbar.height() > 0.0 {
            assert!(
                (l.hbar.top() - l.list.bottom()).abs() < 0.5,
                "horizontal bar {:?} must start right below list {:?}",
                l.hbar,
                l.list
            );
            assert!(
                l.hbar.bottom() <= l.panel.bottom() + 0.5,
                "horizontal bar {:?} must stay inside panel {:?}",
                l.hbar,
                l.panel
            );
        }

        // Lipat (W) aktif: tidak boleh ada lajur geser sama sekali, dan
        // daftar tetap menempel tepat di atas baris aksi.
        h.app.tabs[0].word_wrap = true;
        h.frame_no_input();
        h.frame_no_input();
        let w = vp_layout();
        assert_eq!(w.hbar.height(), 0.0, "wrap ON must not draw a horizontal bar");
        assert!(
            (w.list.bottom() - w.action.top()).abs() < 1.0,
            "with wrap ON the list {:?} must reach the action row {:?}",
            w.list,
            w.action
        );
        assert!(
            w.action.top() >= w.list.bottom() - 0.5,
            "action bar {:?} must sit below list {:?}",
            w.action,
            w.list
        );
    }

    /// Regresi: jumlah baris yang digambar harus muat di dalam daftar.
    /// (Bug asli: `visible` dihitung dari `row_h()` yang hanya perkiraan,
    /// sedangkan baris riil lebih tinggi + ada jarak antar baris → baris
    /// meluber ~100px dan mendorong bilah geser keluar panel.)
    #[test]
    fn headless_visible_rows_fit_inside_list_rect() {
        let mut h = Harness::open_with(300, &|i| {
            format!("2026-09-16 INFO longline{:05} {}", i, "X".repeat(600))
        });
        h.hover_list();
        for _ in 0..3 {
            h.frame_no_input();
        }
        let pitch = ROW_PITCH.with(|p| p.get());
        assert!(pitch > 1.0, "row pitch must be measured, got {pitch}");
        let l = vp_layout();
        let need = l.visible as f32 * pitch;
        if std::env::var("ASISLOG_LAYOUT_DEBUG").is_ok() {
            eprintln!("VPLAYOUT panel={:?}\n  list={:?} hbar_h={} qf_h={} action={:?} ind={:?} visible={} pitch={}", l.panel, l.list, l.hbar.height(), l.qf.height(), l.action, l.ind, l.visible, pitch);
        }
        assert!(
            need <= l.list.height() + pitch + 0.5,
            "{} rows x {}px = {}px overflow list height {}",
            l.visible,
            pitch,
            need,
            l.list.height()
        );
        assert!(l.visible >= 1, "at least one row must be visible");
    }

    #[test]
    fn headless_single_click_starts_line_selection() {
        // Sanity: the pointer reaches the text label (past the gutter).
        let mut h = Harness::open(500);
        h.hover_list();
        h.click_line();
        assert!(
            h.app.tabs[0].sel_anchor.is_some(),
            "single click must start a line selection"
        );
    }

    #[test]
    fn headless_double_click_selects_word() {
        // Regression guard: the nested horizontal ScrollArea used for
        // long lines swallowed pointer gestures, so double-click (word)
        // and partial-text drag stopped working. The list now scrolls via
        // our own offset + bar, so row widgets get the events directly.
        let mut h = Harness::open(500);
        h.hover_list();
        h.double_click_line();
        h.frame_no_input();
        let t = &h.app.tabs[0];
        assert!(
            t.sel_portion.is_some(),
            "double-click must produce a partial-text selection"
        );
        let (ln, cs, ce) = t.sel_portion.unwrap();
        assert!(ce > cs, "selection must span at least one character");
        assert!(ln >= 1, "selection anchored on a real line");
    }

    #[test]
    fn headless_follow_pin_tracks_appends() {        // While stuck, appended rows must pull the view to the new
        // bottom (the only case that re-engages the pin).
        let mut h = Harness::open(2000);
        h.hover_list();
        let path = h.app.tabs[0].doc.path.clone();
        {
            let tab = &mut h.app.tabs[0];
            tab.doc.follow = true;
            tab.follow_ms = 0; // bypass poll throttle in tests
            let total = tab.total_view_rows();
            let vis = tab.last_visible.max(10);
            tab.top_row = total.saturating_sub(vis);
            tab.doc.stick_bottom = true;
        }
        h.frame_no_input();
        let pinned = h.app.tabs[0].top_row;
        // Append 100 lines; poll until follow picks them up.
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            for i in 0..100u32 {
                writeln!(f, "2026-09-16 INFO appended id={:05}", i).unwrap();
            }
            f.sync_all().unwrap();
        }
        for _ in 0..200 {
            h.frame_no_input();
            if h.app.tabs[0].total_view_rows() >= 2100 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(h.app.tabs[0].total_view_rows(), 2100);
        assert!(
            h.app.tabs[0].top_row > pinned,
            "pinned view must track the new bottom ({} -> {})",
            pinned,
            h.app.tabs[0].top_row
        );
        assert!(h.app.tabs[0].doc.stick_bottom);
    }

    fn key_ev(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn shift_click_at(h: &mut Harness, p: egui::Pos2) {
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::SHIFT), egui::Event::PointerMoved(p)]);
        h.frame_events(vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::SHIFT }]);
        h.frame_events(vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::SHIFT }]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    }

    /// Regression ("tidak bisa shift klik untuk block"): Shift+click in the
    /// EMPTY area right of a short line must extend the block like a click
    /// on the text does (only the text label used to sense clicks).
    #[test]
    fn headless_shift_click_empty_row_area_extends_block() {
        let mut h = Harness::open(500);
        h.hover_list();
        h.click_line();
        let a = h.app.tabs[0].sel_anchor.expect("anchor after click");
        shift_click_at(&mut h, egui::pos2(900.0, 500.0));
        let t = &mut h.app.tabs[0];
        let (lo, hi) = t.sel_range().expect("block");
        assert_eq!(lo, a, "anchor kept");
        assert!(hi > a + 2, "shift+click far right must extend the block, got {}..{}", lo, hi);
        let text = t.sel_copy_text().unwrap();
        assert_eq!(text.split('\n').count() as u64, hi - lo + 1, "whole block copied");
    }

    /// Shift+click with no selection yet blocks from the CURRENT line
    /// (e.g. a search hit / goto target), editor-style.
    #[test]
    fn headless_shift_click_without_anchor_starts_at_current_line() {
        let mut h = Harness::open(500);
        h.hover_list();
        h.click_line();
        let cur = h.app.tabs[0].selected_line;
        h.app.tabs[0].sel_clear();
        h.app.tabs[0].selected_line = cur;
        shift_click_at(&mut h, egui::pos2(120.0, 500.0));
        let (lo, hi) = h.app.tabs[0].sel_range().expect("block");
        assert_eq!(lo, cur, "block starts at the current line");
        assert!(hi > cur, "and ends at the shift-clicked line");
    }

    /// Regression ("tidak bisa block pakai Shift+panah"): Shift+Down/Up
    /// grow/shrink a line block from the clicked line; Ctrl+C copies it.
    #[test]
    fn headless_shift_arrows_select_and_copy_block() {
        let mut h = Harness::open(500);
        h.hover_list();
        h.click_line();
        let a = h.app.tabs[0].sel_anchor.unwrap();
        let top_before = h.app.tabs[0].top_row;
        for _ in 0..3 {
            h.frame_events(vec![
                egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
                key_ev(egui::Key::ArrowDown, egui::Modifiers::SHIFT),
            ]);
        }
        h.frame_events(vec![key_ev(egui::Key::ArrowUp, egui::Modifiers::SHIFT)]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(h.app.tabs[0].sel_range(), Some((a, a + 2)), "3 down, 1 up = 3 lines");
        assert_eq!(h.app.tabs[0].top_row, top_before, "Shift+arrow selects, it does not scroll");
        let copied = h.ctrl_c().expect("Ctrl+C copies the block");
        assert_eq!(copied.split('\n').count(), 3);
        // Shift+PgDn past the screen keeps the caret visible.
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
            key_ev(egui::Key::PageDown, egui::Modifiers::SHIFT),
        ]);
        h.frame_events(vec![key_ev(egui::Key::PageDown, egui::Modifiers::SHIFT)]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        let t = &h.app.tabs[0];
        let (_, hi) = t.sel_range().unwrap();
        let row = t.view_row_of_line(hi).unwrap();
        assert!(row >= t.top_row && row < t.top_row + t.last_visible, "caret stays on screen");
    }

    /// Ctrl+wheel over the log changes the LOG font size (not UI zoom)
    /// and does not scroll.
    #[test]
    fn headless_ctrl_wheel_changes_log_font() {
        let mut h = Harness::open(2000);
        h.hover_list();
        let f0 = h.app.log_font;
        let z0 = h.app.zoom;
        let wheel = |dy: f32| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::CTRL,
        };
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::CTRL), wheel(1.0)]);
        h.frame_events(vec![wheel(1.0)]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(h.app.log_font, f0 + 2.0, "two notches up = +2 pt");
        assert_eq!(h.app.zoom, z0, "UI zoom untouched");
        assert_eq!(h.app.tabs[0].top_row, 0, "Ctrl+wheel must not scroll");
        let mono = h.ctx.global_style().text_styles[&egui::TextStyle::Monospace].size;
        assert!((mono - (f0 + 2.0) * z0).abs() < 0.01, "monospace style follows log_font");
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::CTRL), wheel(-1.0)]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(h.app.log_font, f0 + 1.0);
    }

    /// Ctrl+J hides the results panel completely (log gets the space)
    /// and brings it back.
    #[test]
    fn headless_ctrl_j_toggles_results_panel() {
        let mut h = Harness::open(500);
        h.hover_list();
        let hidden0 = h.app.results_hidden;
        let ctrl_j = |h: &mut Harness| {
            h.frame_events(vec![
                egui::Event::ModifiersChanged(egui::Modifiers::CTRL),
                key_ev(egui::Key::J, egui::Modifiers::CTRL),
            ]);
            h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        };
        ctrl_j(&mut h);
        assert_eq!(h.app.results_hidden, !hidden0);
        ctrl_j(&mut h);
        assert_eq!(h.app.results_hidden, hidden0);
        assert!(!h.app.results_min, "showing the panel also un-minimizes it");
    }

    /// Regression ("sudah diblok tapi tidak bisa Ctrl+C"): with Shift still
    /// held after Shift+panah, egui-winit does NOT emit `Event::Copy` (only
    /// for Ctrl alone) but a plain Key::C with Ctrl+Shift. That must copy.
    #[test]
    fn headless_ctrl_c_with_shift_still_held_copies_block() {
        let mut h = Harness::open(500);
        h.hover_list();
        h.click_line();
        let a = h.app.tabs[0].sel_anchor.unwrap();
        let cs = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
            key_ev(egui::Key::ArrowDown, egui::Modifiers::SHIFT),
        ]);
        h.frame_events(vec![key_ev(egui::Key::ArrowDown, egui::Modifiers::SHIFT)]);
        assert_eq!(h.app.tabs[0].sel_range(), Some((a, a + 2)));
        let raw = egui::RawInput {
            screen_rect: Some(Harness::screen()),
            events: vec![egui::Event::ModifiersChanged(cs), key_ev(egui::Key::C, cs)],
            ..Default::default()
        };
        let mut out = h.ctx.run_ui(raw, |ui| {
            let c = ui.ctx().clone();
            eframe::App::logic(&mut h.app, &c, &mut h.frame);
            eframe::App::ui(&mut h.app, ui, &mut h.frame)
        });
        out.textures_delta.clear();
        let copied = out.platform_output.commands.into_iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(s) => Some(s),
            _ => None,
        });
        assert_eq!(copied.expect("Ctrl+Shift+C copies").split('\n').count(), 3);
    }

    /// After Ctrl+wheel, one action brings log font AND zoom back to 100%.
    #[test]
    fn headless_ctrl_0_resets_text_size_to_default() {
        let mut h = Harness::open(500);
        h.hover_list();
        let ctx = h.ctx.clone();
        h.app.set_log_font(&ctx, 20.0);
        h.app.bump_zoom(&ctx, 1.3);
        assert!(h.app.text_size_changed());
        assert!(h.app.text_size_pct() > 100);
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::CTRL),
            key_ev(egui::Key::Num0, egui::Modifiers::CTRL),
        ]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(h.app.log_font, 14.0);
        assert_eq!(h.app.zoom, 1.0);
        assert!(!h.app.text_size_changed());
        assert_eq!(h.app.text_size_pct(), 100);
        let mono = h.ctx.global_style().text_styles[&egui::TextStyle::Monospace].size;
        assert!((mono - 14.0).abs() < 0.01);
    }

    /// Regression ("Ctrl+C tidak bisa saat mencari, hasil ikut di blok"):
    /// in "Hanya cocok" the block spans visible HIT rows only; it used to
    /// copy every hidden line between them (16 MB cap on big logs -> no
    /// copy). Now exactly the visible rows are copied and counted.
    #[test]
    fn headless_block_in_hits_view_copies_only_visible_rows() {
        let mut h = Harness::open(3000);
        h.hover_list();
        {
            let t = &mut h.app.tabs[0];
            t.doc.hits = [5u64, 900, 2500]
                .iter()
                .map(|&line| crate::engine::search::Hit { line, byte: 0, col_start: 0, col_end: 4 })
                .collect();
            t.view_mode = crate::app::tab::ViewMode::Hits;
            t.refresh_mode_map();
        }
        h.frame_no_input();
        // Click the first visible row (hit line 5), Shift+Down twice.
        let top = h.app.tabs[0].view_row_of_line(5);
        assert_eq!(top, Some(0));
        h.app.tabs[0].sel_start(5, false);
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
            key_ev(egui::Key::ArrowDown, egui::Modifiers::SHIFT),
        ]);
        h.frame_events(vec![key_ev(egui::Key::ArrowDown, egui::Modifiers::SHIFT)]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(h.app.tabs[0].sel_range(), Some((5, 2500)));
        assert_eq!(h.app.tabs[0].sel_line_count(), 3, "count = visible rows");
        let copied = h.ctrl_c().expect("Ctrl+C copies in Hanya cocok");
        let lines: Vec<&str> = copied.split('\n').collect();
        assert_eq!(lines.len(), 3, "only the 3 visible hit rows: {:?}", lines);
        assert!(lines[0].contains("id=00004") && lines[1].contains("id=00899") && lines[2].contains("id=02499"));
    }

    fn wheel_down(h: &mut Harness) {
        h.frame_events(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::default(),
        }]);
    }

    /// Regression ("full screen + Ctrl+F -> scroll mouse mati"): the
    /// search HUD was treated as a modal dialog, so the wheel froze.
    #[test]
    fn headless_wheel_scrolls_with_fullscreen_search_hud_open() {
        let mut h = Harness::open(5000);
        h.app.zen_mode = true;
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::CTRL),
            key_ev(egui::Key::F, egui::Modifiers::CTRL),
        ]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert!(h.app.zen_search_open, "Ctrl+F opens the HUD");
        for _ in 0..4 {
            h.frame_no_input();
        }
        assert!(h.ctx.text_edit_focused(), "HUD field focused after Ctrl+F");
        h.hover_list();
        wheel_down(&mut h);
        assert!(h.app.tabs[0].top_row > 0, "wheel must scroll the log while the HUD is open and focused");
    }

    /// Typing in the normal Cari field and then wheeling over the log
    /// scrolls it (the wheel is not keyboard input).
    #[test]
    fn headless_wheel_scrolls_while_search_field_focused() {
        let mut h = Harness::open(5000);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cari")));
        h.frame_no_input();
        h.frame_no_input();
        assert!(h.ctx.text_edit_focused(), "precondition: Cari focused");
        h.hover_list();
        wheel_down(&mut h);
        assert!(h.app.tabs[0].top_row > 0);
    }

    /// Regression ("Pilihan melebihi 16 MB"): a ~20 MB block copies now.
    #[test]
    fn headless_copy_block_over_16mb() {
        let pad = "x".repeat(90);
        let mut h = Harness::open_with(220_000, &move |i| format!("{:06} {}", i, pad));
        h.hover_list();
        h.click_line();
        h.frame_events(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::CTRL),
            key_ev(egui::Key::A, egui::Modifiers::CTRL),
        ]);
        h.frame_events(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        let t0 = std::time::Instant::now();
        let copied = h.ctrl_c().expect("20 MB block copies");
        assert!(copied.len() > 16 * 1024 * 1024, "len {}", copied.len());
        assert_eq!(copied.split('\n').count(), 220_000);
        assert!(copied.starts_with("000000 ") && copied.ends_with(&format!("219999 {}", "x".repeat(90))));
        assert!(t0.elapsed().as_secs_f32() < 10.0, "bulk copy is fast: {:?}", t0.elapsed());
    }

    /// Ctrl+S path: the selection is saved to a file (no clipboard cap),
    /// whole block and a filtered ("Hanya cocok") block.
    #[test]
    fn headless_save_selection_to_file() {
        let mut h = Harness::open(500);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sel.txt");
        let t = &mut h.app.tabs[0];
        t.sel_start(10, false);
        t.sel_extend(14);
        let (n, _) = t.sel_save_to_file(&p).unwrap();
        assert_eq!(n, 5);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().count(), 5);
        assert!(text.lines().next().unwrap().contains("id=00009"));
        // Filtered view: only the visible rows.
        t.doc.hits = [20u64, 300, 450]
            .iter()
            .map(|&line| crate::engine::search::Hit { line, byte: 0, col_start: 0, col_end: 4 })
            .collect();
        t.view_mode = crate::app::tab::ViewMode::Hits;
        t.refresh_mode_map();
        t.sel_start(20, false);
        t.sel_extend(450);
        let (n, _) = t.sel_save_to_file(&p).unwrap();
        assert_eq!(n, 3);
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().count(), 3);
    }
}
