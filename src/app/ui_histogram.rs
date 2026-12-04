// English comments: Interactive Time Histogram panel (C-C4: click-to-jump).

use super::AsisLogApp;
use crate::engine::format_count;

/// "YYYY-MM-DD HH:MM" for a unix-minute bucket start (UTC civil date).
fn minute_label(unix_min: i64) -> String {
    let secs = unix_min * 60;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, rem / 3600, (rem % 3600) / 60)
}

impl AsisLogApp {
    pub(crate) fn render_histogram_panel(&mut self, root: &mut egui::Ui, ctx: &egui::Context, cur_idx: usize) {
        let lang = self.lang;
        let mut close = false;
        let mut jump_target_row: Option<u64> = None;
        let mut jump_line: Option<u64> = None;
        let dark = ctx.global_style().visuals.dark_mode;

        let tab = &mut self.tabs[cur_idx];
        let total_rows = tab.total_view_rows();

        egui::Panel::bottom("histogram_panel")
            .resizable(true)
            .default_size(140.0)
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(lang.tr("Histogram ERROR per Menit (Klik bar untuk melompat)"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text(lang.tr("Tutup panel histogram")).clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();

                if let Some(hist) = tab.time_hist.as_ref() {
                    let max_c = hist.counts.iter().max().copied().unwrap_or(0);
                    if max_c == 0 || hist.counts.is_empty() {
                        ui.label(lang.tr("Tidak ada data ERROR tercatat dalam histogram."));
                        return;
                    }

                    let avail_w = ui.available_width().max(200.0);
                    let chart_h = 90.0;
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, chart_h), egui::Sense::hover());
                    let painter = ui.painter_at(rect);

                    // Background chart
                    painter.rect_filled(
                        rect,
                        4.0,
                        if dark { egui::Color32::from_gray(24) } else { egui::Color32::from_gray(240) },
                    );

                    let n = hist.counts.len();
                    let bar_w = rect.width() / n as f32;

                    for (i, &c) in hist.counts.iter().enumerate() {
                        let h_frac = if max_c > 0 { c as f32 / max_c as f32 } else { 0.0 };
                        let bar_h = (h_frac * (chart_h - 10.0)).max(if c > 0 { 3.0 } else { 0.0 });
                        let x0 = rect.left() + i as f32 * bar_w;
                        let x1 = x0 + (bar_w - 1.0).max(1.0);
                        let y1 = rect.bottom() - 4.0;
                        let y0 = y1 - bar_h;

                        let bar_rect = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                        let color = if c > 0 {
                            egui::Color32::from_rgb(235, 75, 75)
                        } else {
                            egui::Color32::from_gray(if dark { 40 } else { 220 })
                        };

                        painter.rect_filled(bar_rect, 1.0, color);

                        // Interaction per bar: hover tooltip & click to jump
                        let bar_resp = ui.interact(
                            egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())),
                            ui.scope_id().with(i),
                            egui::Sense::click(),
                        );

                        if bar_resp.clicked() {
                            // Jump to the bucket's FIRST line (exact), falling
                            // back to the proportional row only when unknown.
                            match hist.first_line.get(i).copied().filter(|&l| l > 0) {
                                Some(l) => jump_line = Some(l),
                                None => {
                                    let frac = i as f64 / n as f64;
                                    jump_target_row = Some(
                                        ((frac * total_rows as f64) as u64).min(total_rows.saturating_sub(1)),
                                    );
                                }
                            }
                        }

                        if bar_resp.hovered() {
                            painter.rect_filled(
                                egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())),
                                0.0,
                                egui::Color32::from_rgba_premultiplied(255, 255, 255, 40),
                            );
                            let minute = hist.start_min + i as i64 * hist.step_min.max(1);
                            let when = minute_label(minute);
                            bar_resp.on_hover_ui(|ui| {
                                ui.label(egui::RichText::new(lang.f3("Bin #{}/{} · {} ERROR", i + 1, n, format_count(c as u64))).strong());
                                ui.monospace(&when);
                                ui.small(lang.tr("Klik untuk lompat ke baris waktu ini"));
                            });
                        }
                    }
                } else {
                    ui.label(lang.tr("Histogram waktu sedang dihitung di latar belakang atau file tidak memiliki cap waktu."));
                }
            });

        if let Some(ln) = jump_line {
            self.tabs[cur_idx].nav_to(ln);
        }
        if let Some(target) = jump_target_row {
            let tab = &mut self.tabs[cur_idx];
            tab.top_row = target;
            tab.doc.stick_bottom = false;
            if let Some(ln) = tab.row_to_line(target) {
                tab.selected_line = ln;
                tab.record_nav(ln);
            }
        }

        if close {
            self.hist_panel_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn minute_label_matches_parser() {
        let t = crate::engine::Doc::parse_timestamp_prefix("2026-10-15 13:37:00").unwrap();
        assert_eq!(super::minute_label(t / 60), "2026-10-15 13:37");
    }
}
