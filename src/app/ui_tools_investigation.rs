// English comments: UI panels for investigation tools: Top-N aggregation & Hex peek.

use super::AsisLogApp;
use crate::engine::format_count;
use crate::engine::top_n::{TopItem, TopKind};

/// Background exact Top-N job.
pub struct TopNJob {
    rx: std::sync::mpsc::Receiver<Option<(Vec<TopItem>, u64)>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    started: std::time::Instant,
}

impl AsisLogApp {
    /// Start an exact whole-file Top-N in the background (was a sampled
    /// scan of ~50k lines on the UI thread).
    pub(crate) fn start_top_n(&mut self, cur_idx: usize, kind: TopKind) {
        if let Some(j) = &self.top_n.job {
            j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let Some(tab) = self.tabs.get(cur_idx) else { return };
        let Some(mm) = tab.doc.mmap_arc() else {
            self.top_n.note = self.lang.tr("File kosong.").to_string();
            return;
        };
        let (enc, bom) = (tab.doc.encoding(), tab.doc.bom_len);
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::engine::top_n::top_bytes(&mm, enc, bom, kind, 20, &cancel));
            });
        }
        self.top_n.results.clear();
        self.top_n.note = self.lang.tr("Menghitung seluruh file di latar…").to_string();
        self.top_n.job = Some(TopNJob { rx, cancel, started: std::time::Instant::now() });
    }

    fn poll_top_n(&mut self, ctx: &egui::Context) {
        let Some(j) = &self.top_n.job else { return };
        match j.rx.try_recv() {
            Ok(Some((items, lines))) => {
                let secs = j.started.elapsed().as_secs_f32();
                self.top_n.results = items.into_iter().map(|it| (it.label, it.count)).collect();
                self.top_n.note = self.lang.f2(
                    "Eksak: {} baris dipindai ({} dtk).",
                    format_count(lines),
                    format!("{:.2}", secs),
                );
                self.top_n.job = None;
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.top_n.note = self.lang.tr("Dibatalkan.").to_string();
                self.top_n.job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }

    /// Panel agregasi Top-N (C-C1).
    pub(crate) fn render_top_n_panel(&mut self, ctx: &egui::Context, cur_idx: usize) {
        let lang = self.lang;
        let mut close = false;
        let mut apply_filter: Option<String> = None;
        let mut start: Option<TopKind> = None;
        self.poll_top_n(ctx);
        let running = self.top_n.job.is_some();

        egui::Window::new(lang.tr("Agregasi Top-N (Error & Sesi)"))
            .default_width(520.0)
            .default_height(340.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!running, egui::Button::new(lang.tr("Top Error"))).clicked() {
                        start = Some(TopKind::Errors);
                    }
                    if ui.add_enabled(!running, egui::Button::new(lang.tr("Top Sesi"))).clicked() {
                        start = Some(TopKind::Sessions);
                    }
                    if running {
                        ui.spinner();
                        if ui.small_button(lang.tr("■ Batal")).clicked() {
                            if let Some(j) = &self.top_n.job {
                                j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });
                });
                if !self.top_n.note.is_empty() {
                    ui.weak(&self.top_n.note);
                }
                ui.separator();

                if self.top_n.results.is_empty() {
                    ui.label(lang.tr("Klik tombol di atas untuk menganalisis 10 error atau sesi terbanyak."));
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (i, (label, count)) in self.top_n.results.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.strong(format!("#{}. [{}x]", i + 1, format_count(*count as u64)));
                                if ui.small_button(lang.tr("Saring")).on_hover_text(lang.tr("Jadikan filter pencarian")).clicked() {
                                    apply_filter = Some(label.clone());
                                }
                                ui.label(egui::RichText::new(label).monospace());
                            });
                        }
                    });
                }
            });

        if let Some(k) = start {
            self.start_top_n(cur_idx, k);
        }
        if let Some(f) = apply_filter {
            let tab = &mut self.tabs[cur_idx];
            tab.search_text = f;
            tab.start_search(&mut self.history);
        }
        if close {
            self.top_n.open = false;
            if let Some(j) = &self.top_n.job {
                j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Mode Hex Peek file biner/korup (C-C5).
    pub(crate) fn render_hex_peek_panel(&mut self, ctx: &egui::Context, cur_idx: usize) {
        let lang = self.lang;
        let mut close = false;
        let tab = &mut self.tabs[cur_idx];
        let file_size = tab.doc.size;

        egui::Window::new(lang.tr("Hex Peek (Mode Inspeksi Biner Aman)"))
            .default_width(620.0)
            .default_height(400.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{}: {} ({})", lang.tr("File"), tab.doc.file_name, crate::engine::format_size(file_size)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();

                // Hitung offset byte dari baris yang sedang dipilih
                let sel_byte = tab.doc.line_byte_range(tab.selected_line)
                    .map(|(s, _)| s)
                    .unwrap_or(0) as usize;

                let bytes = tab.doc.read_range(sel_byte as u64, sel_byte as u64 + 512);
                let hex_lines = crate::engine::decode::format_hex_lines(&bytes, sel_byte);

                ui.label(lang.f1("Menampilkan 512 byte mulai offset 0x{}:", format!("{:08x}", sel_byte)));

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for line in hex_lines {
                        ui.label(egui::RichText::new(line).monospace());
                    }
                });
            });

        if close {
            self.hex_peek_open = false;
        }
    }
}
