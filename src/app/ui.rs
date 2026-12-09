// English comments: eframe::App impl + update orchestrator (split from app.rs).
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

impl eframe::App for AsisLogApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Tulis sesi + config saat keluar (best effort, tanpa panel).
        self.save_session();
        if self.cfg_dirty {
            self.save_config();
        }
    }

    /// Background polling + repaint pacing. eframe 0.38 calls this before
    /// every `ui` pass AND while the window is minimized/occluded (when no
    /// `ui` pass runs), so follow mode, indexing and searches keep moving.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background(ctx);
        self.schedule_repaint(ctx);
    }

    // egui 0.38: the app draws into a root `Ui` (panels live inside it);
    // window-level code keeps using the Context.
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = root.ctx().clone();
        let ctx = &ctx_owned;
        // Startup maximize enforcement: send unconditionally for the
        // first frames (the OS-reported flag can claim "maximized"
        // while the window is still normal-sized, so no early exit on
        // it). Harmless duplicates: winit issues ShowWindow(SW_MAXIMIZE),
        // then the probe retires forever (manual un-maximize respected).
        if self.maximize_probe > 0 {
            self.maximize_probe -= 1;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            // Opt-in telemetry for stubborn window managers:
            // ASISLOG_WINPROBE=1 logs viewport geometry to
            // %TEMP%/asislog-winprobe.log (first 90 frames).
            if std::env::var("ASISLOG_WINPROBE").as_deref() == Ok("1") {
                let vp = ctx.input(|i| i.viewport().clone());
                let msgs = ctx.input(|i| {
                    i.viewport()
                        .monitor_size
                        .map(|m| format!("{}x{}", m.x as i32, m.y as i32))
                        .unwrap_or_else(|| "?".to_string())
                });
                let line = format!(
                    "frame={} screen={}x{} maximized={:?} monitor={}\n",
                    60 - self.maximize_probe as i32,
                    ctx.content_rect().width() as i32,
                    ctx.content_rect().height() as i32,
                    vp.maximized,
                    msgs,
                );
                let mut p = std::env::temp_dir();
                p.push("asislog-winprobe.log");
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&p)
                {
                    let _ = f.write_all(line.as_bytes());
                }
            }
        }
        self.poll_input(ctx);
        self.render_toolbar(root, ctx);
        if self.tabs.is_empty() {
            self.render_empty(root, ctx);
            ctx.request_repaint_after(Duration::from_millis(400));
            return;
        }
        let cur_idx = self.current.min(self.tabs.len() - 1);
        if !self.zen_mode {
            // Search first (the hero row), then context + filter.
            self.render_search(root, ctx, cur_idx);
            self.render_tools(root, ctx, cur_idx);
        } else if self.zen_search_open {
            self.render_zen_search(ctx, cur_idx);
        }
        if !(self.zen_mode && self.zen_search_open) {
            self.zen_hud_was_open = false;
        }
        self.render_panels(root, ctx, cur_idx);
        // Side/bottom panels must be laid out BEFORE the CentralPanel (the
        // viewport); added after it, the histogram overlapped the log.
        if self.hist_panel_open {
            self.render_histogram_panel(root, ctx, cur_idx);
        }
        self.render_viewport(root, ctx, cur_idx);
        self.render_dialogs_main(ctx, cur_idx);
        self.render_highlight(ctx);
        self.render_misc(ctx, cur_idx);
        if self.top_n.open {
            self.render_top_n_panel(ctx, cur_idx);
        }
        if self.hex_peek_open {
            self.render_hex_peek_panel(ctx, cur_idx);
        }
        if self.analyze_open {
            self.render_analyze(ctx, cur_idx);
        }
        if self.palette_open {
            self.render_palette(ctx);
        }
    }
}

impl AsisLogApp {
    fn schedule_repaint(&self, ctx: &egui::Context) {
        // Repaint hanya saat ada yang bergerak: indeks/search/filter/marker
        // latar, debounce tertunda, follow aktif, unduhan, atau catatan
        // follow yang harus kedaluwarsa. Idle = tanpa repaint paksa
        // (egui tetap repaint saat ada input); jaring pengaman 2 dtk agar
        // tak ada indikator yang macet bila satu kasus terlewat.
        let busy = self.dl_rx.is_some()
            || self.tabs.iter().any(|t| {
                !t.doc.index.complete
                    || t.doc.search_in_progress
                    || t.debounce_at.is_some()
                    || t.doc.follow
                    || t.index_rx.is_some()
                    || t.search_rx.is_some()
                    || t.filter_rx.is_some()
                    || t.marker_rx.is_some()
                    || t.follow_note.is_some()
                    || t.qf_open
                    || t.jump_job.is_some()
                    || t.export_rx.is_some()
            });
        if busy {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }
}
