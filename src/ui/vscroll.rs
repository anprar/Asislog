// English comments: vertical scrollbar for the virtual log list.
//
// Standard desktop behaviour (Windows/GTK/Qt), which the old "click =
// proportional jump" bar lacked — on a 300 M-line file one pixel of track
// is ~1 M lines, so the bar could only leap:
//   * arrow buttons step ONE line; holding them auto-repeats;
//   * a click on the track pages toward the pointer; holding it repeats
//     until the thumb reaches the pointer;
//   * the thumb drags RELATIVE to the grab point (pressing it never jumps);
//   * Shift while dragging = fine mode (1 px = 1 line);
//   * Shift+click on the track jumps straight there (old behaviour, opt-in);
//   * right click = context menu (scroll here / top / bottom / page).
// Geometry and stepping are pure functions so they are unit-tested
// without an egui context.

use crate::i18n::Lang;

/// Height of each arrow button.
pub const ARROW_H: f32 = 18.0;
/// Minimum thumb height (stays grabbable on huge files).
pub const MIN_THUMB: f32 = 24.0;
/// Delay before a held arrow/track starts repeating, seconds.
const REPEAT_DELAY: f64 = 0.35;
/// Repeat interval for arrows (lines) and track (pages), seconds.
const REPEAT_ARROW: f64 = 0.03;
const REPEAT_PAGE: f64 = 0.07;
/// Fine drag: rows moved per pixel with Shift held.
const FINE_ROWS_PER_PX: f64 = 1.0;

/// Which part of the bar a point is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Part {
    #[default]
    None,
    ArrowUp,
    ArrowDown,
    TrackAbove,
    TrackBelow,
    Thumb,
}

/// Laid-out rectangles of the bar.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub arrow_up: egui::Rect,
    pub track: egui::Rect,
    pub thumb: egui::Rect,
    pub arrow_down: egui::Rect,
}

/// Highest valid top row (the last page still fills the view).
pub fn max_top(total_rows: u64, visible: u64) -> u64 {
    total_rows.saturating_sub(visible.max(1))
}

/// Lay out arrows, track and thumb inside `rect`.
pub fn geometry(rect: egui::Rect, top_row: u64, total_rows: u64, visible: u64) -> Geometry {
    let arrow_h = ARROW_H.min(rect.height() / 4.0);
    let arrow_up = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), arrow_h));
    let arrow_down = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - arrow_h),
        rect.max,
    );
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left(), arrow_up.bottom()),
        egui::pos2(rect.right(), arrow_down.top()),
    );
    let th = thumb_height(track.height(), total_rows, visible);
    let mt = max_top(total_rows, visible);
    let f = if mt > 0 {
        (top_row.min(mt) as f64 / mt as f64) as f32
    } else {
        0.0
    };
    let y0 = track.top() + f * (track.height() - th);
    let thumb = egui::Rect::from_min_size(
        egui::pos2(track.left() + 2.0, y0),
        egui::vec2((track.width() - 4.0).max(1.0), th),
    );
    Geometry { arrow_up, track, thumb, arrow_down }
}

fn thumb_height(track_h: f32, total_rows: u64, visible: u64) -> f32 {
    let total = total_rows.max(1) as f64;
    let frac = (visible.max(1) as f64 / total).min(1.0);
    ((frac * track_h as f64) as f32).clamp(MIN_THUMB.min(track_h), track_h.max(1.0))
}

/// Part under `p` (x is ignored: the whole column width counts).
pub fn hit(g: &Geometry, p: egui::Pos2) -> Part {
    if p.y < g.arrow_up.top() || p.y > g.arrow_down.bottom() {
        Part::None
    } else if p.y < g.arrow_up.bottom() {
        Part::ArrowUp
    } else if p.y >= g.arrow_down.top() {
        Part::ArrowDown
    } else if p.y < g.thumb.top() {
        Part::TrackAbove
    } else if p.y > g.thumb.bottom() {
        Part::TrackBelow
    } else {
        Part::Thumb
    }
}

/// Top row that centres the thumb on pointer y (Shift+click / "scroll here").
pub fn row_at(g: &Geometry, y: f32, total_rows: u64, visible: u64) -> u64 {
    let th = g.thumb.height();
    let span = (g.track.height() - th).max(1.0);
    let f = ((y - g.track.top() - th / 2.0) / span).clamp(0.0, 1.0) as f64;
    let mt = max_top(total_rows, visible);
    ((f * mt as f64).round() as u64).min(mt)
}

/// One step of a held part. Track steps go toward the pointer and stop
/// once the thumb covers it (no overshoot / oscillation).
pub fn step(part: Part, top_row: u64, total_rows: u64, visible: u64, page: u64) -> u64 {
    let mt = max_top(total_rows, visible);
    let page = page.max(1);
    match part {
        Part::ArrowUp => top_row.saturating_sub(1),
        // Keys may park the view past `mt` (last line on top): stepping
        // down there must never pull the view back up.
        Part::ArrowDown if top_row >= mt => top_row,
        Part::TrackBelow if top_row >= mt => top_row,
        Part::ArrowDown => (top_row + 1).min(mt),
        Part::TrackAbove => top_row.saturating_sub(page),
        Part::TrackBelow => (top_row + page).min(mt),
        Part::Thumb | Part::None => top_row,
    }
}

/// Relative thumb drag: rows moved for `dy` pixels since the grab.
pub fn drag_rows(
    g: &Geometry,
    start_row: u64,
    dy: f32,
    fine: bool,
    total_rows: u64,
    visible: u64,
) -> u64 {
    let mt = max_top(total_rows, visible);
    let delta = if fine {
        dy as f64 * FINE_ROWS_PER_PX
    } else {
        let span = (g.track.height() - g.thumb.height()).max(1.0) as f64;
        dy as f64 / span * mt as f64
    };
    let r = (start_row as f64 + delta).round();
    (r.max(0.0) as u64).min(mt)
}

/// egui temp-memory key of the last bar rect.
pub fn rect_id() -> egui::Id {
    egui::Id::unique("asislog_vscroll_rect")
}

/// Per-bar press state kept in egui temp memory between frames.
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    part: Part,
    next_at: f64,
    grab_y: f32,
    start_row: u64,
    fine: bool,
}

/// What the bar asks the viewport to do this frame.
pub struct Outcome {
    /// New top row, when it changed.
    pub top_row: Option<u64>,
    pub response: egui::Response,
}

/// Paint + interact. `page` = rows per page (wrapped views page by the rows
/// that were fully visible). Returns the new top row if the user moved it.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    top_row: u64,
    total_rows: u64,
    visible: u64,
    page: u64,
    dark: bool,
    lang: Lang,
) -> Outcome {
    let id = ui.scope_id().with("asislog_vscroll");
    let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
    // Last laid-out bar rect (headless tests locate the bar through it).
    ui.data_mut(|d| d.insert_temp(rect_id(), rect));
    let g = geometry(rect, top_row, total_rows, visible);
    let (now, shift, pointer, pressed_now) = ui.input(|i| {
        (
            i.time,
            i.modifiers.shift,
            i.pointer.interact_pos(),
            i.pointer.primary_pressed(),
        )
    });
    let mut held: Held = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let mut new_top = top_row;

    let down_on = resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_down());
    if down_on {
        if let Some(p) = pointer {
            if held.part == Part::None || pressed_now {
                // Fresh press: decide what was grabbed.
                let part = hit(&g, p);
                held = Held { part, next_at: now + REPEAT_DELAY, grab_y: p.y, start_row: top_row, fine: shift };
                match part {
                    Part::TrackAbove | Part::TrackBelow if shift => {
                        // Shift+click: jump there, then keep dragging.
                        new_top = row_at(&g, p.y, total_rows, visible);
                        held.part = Part::Thumb;
                        held.start_row = new_top;
                        held.fine = false;
                    }
                    Part::Thumb | Part::None => {}
                    _ => new_top = step(part, top_row, total_rows, visible, page),
                }
            } else if held.part == Part::Thumb {
                if shift != held.fine {
                    // Modifier flipped mid-drag: rebase so nothing jumps.
                    held.fine = shift;
                    held.grab_y = p.y;
                    held.start_row = top_row;
                }
                new_top = drag_rows(&g, held.start_row, p.y - held.grab_y, held.fine, total_rows, visible);
            } else if now >= held.next_at {
                // Auto-repeat; track repeats only while the pointer is still
                // on the same side of the thumb.
                let still = match held.part {
                    Part::TrackAbove | Part::TrackBelow => hit(&g, p) == held.part,
                    other => hit(&g, p) == other,
                };
                if still {
                    new_top = step(held.part, top_row, total_rows, visible, page);
                }
                let iv = if matches!(held.part, Part::ArrowUp | Part::ArrowDown) {
                    REPEAT_ARROW
                } else {
                    REPEAT_PAGE
                };
                held.next_at = now + iv;
            }
            if held.part != Part::Thumb {
                let wait = (held.next_at - now).max(0.0);
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait));
            }
        }
        ui.data_mut(|d| d.insert_temp(id, held));
    } else if held.part != Part::None {
        ui.data_mut(|d| d.remove::<Held>(id));
        held = Held::default();
    }

    // ---- paint ----
    let painter = ui.painter_at(rect);
    let (track_bg, border, thumb_c, thumb_hot, arrow_c, part_hover) = if dark {
        (
            egui::Color32::from_gray(38),
            egui::Color32::from_gray(70),
            egui::Color32::from_gray(120),
            egui::Color32::from_gray(160),
            egui::Color32::from_gray(190),
            egui::Color32::from_gray(58),
        )
    } else {
        (
            egui::Color32::from_gray(212),
            egui::Color32::from_gray(170),
            egui::Color32::from_gray(140),
            egui::Color32::from_gray(100),
            egui::Color32::from_gray(60),
            egui::Color32::from_gray(190),
        )
    };
    painter.rect_filled(rect, 6.0, track_bg);
    painter.rect_stroke(rect, 6.0, egui::Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    let hover_part = if resp.hovered() {
        resp.hover_pos().map(|p| hit(&g, p)).unwrap_or_default()
    } else {
        Part::None
    };
    for (r, up, part) in [(g.arrow_up, true, Part::ArrowUp), (g.arrow_down, false, Part::ArrowDown)] {
        if hover_part == part || held.part == part {
            painter.rect_filled(r.shrink(2.0), 4.0, part_hover);
        }
        let c = r.center();
        let s = 4.0;
        let (a, b, tip) = if up {
            (egui::pos2(c.x - s, c.y + s * 0.5), egui::pos2(c.x + s, c.y + s * 0.5), egui::pos2(c.x, c.y - s * 0.6))
        } else {
            (egui::pos2(c.x - s, c.y - s * 0.5), egui::pos2(c.x + s, c.y - s * 0.5), egui::pos2(c.x, c.y + s * 0.6))
        };
        painter.add(egui::Shape::convex_polygon(vec![a, b, tip], arrow_c, egui::Stroke::NONE));
    }
    let hot = hover_part == Part::Thumb || held.part == Part::Thumb;
    // Repaint uses the NEW position so the thumb never lags a frame.
    let g_now = geometry(rect, new_top, total_rows, visible);
    painter.rect_filled(g_now.thumb, 4.0, if hot { thumb_hot } else { thumb_c });

    // ---- right-click menu (Windows parity) ----
    let menu_y = resp.interact_pointer_pos().map(|p| p.y);
    if let Some(y) = menu_y {
        ui.data_mut(|d| d.insert_temp(id.with("menu_y"), y));
    }
    let mut menu_top: Option<u64> = None;
    resp.context_menu(|ui| {
        let y: Option<f32> = ui.data(|d| d.get_temp(id.with("menu_y")));
        if let Some(y) = y {
            if ui.button(lang.tr("Gulir ke sini")).clicked() {
                menu_top = Some(row_at(&g, y, total_rows, visible));
                ui.close();
            }
            ui.separator();
        }
        if ui.button(lang.tr("Paling atas")).clicked() {
            menu_top = Some(0);
            ui.close();
        }
        if ui.button(lang.tr("Paling bawah")).clicked() {
            menu_top = Some(max_top(total_rows, visible));
            ui.close();
        }
        ui.separator();
        if ui.button(lang.tr("Halaman naik")).clicked() {
            menu_top = Some(step(Part::TrackAbove, top_row, total_rows, visible, page));
            ui.close();
        }
        if ui.button(lang.tr("Halaman turun")).clicked() {
            menu_top = Some(step(Part::TrackBelow, top_row, total_rows, visible, page));
            ui.close();
        }
    });
    if let Some(t) = menu_top {
        new_top = t;
    }

    Outcome {
        top_row: (new_top != top_row).then_some(new_top),
        response: resp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(28.0, 436.0))
    }

    #[test]
    fn layout_has_arrows_and_track() {
        let g = geometry(bar(), 0, 1_000_000, 20);
        assert_eq!(g.arrow_up.height(), ARROW_H);
        assert_eq!(g.arrow_down.height(), ARROW_H);
        assert!((g.track.height() - (436.0 - 2.0 * ARROW_H)).abs() < 0.01);
        // Huge file: thumb clamps to the minimum, sits at the top.
        assert_eq!(g.thumb.height(), MIN_THUMB);
        assert_eq!(g.thumb.top(), g.track.top());
    }

    #[test]
    fn thumb_reaches_bottom_at_max_top() {
        let total = 337_662_998;
        let g = geometry(bar(), max_top(total, 20), total, 20);
        assert!((g.thumb.bottom() - g.track.bottom()).abs() < 0.01);
    }

    #[test]
    fn hit_classifies_parts() {
        let g = geometry(bar(), 500_000, 1_000_000, 20);
        assert_eq!(hit(&g, egui::pos2(10.0, 5.0)), Part::ArrowUp);
        assert_eq!(hit(&g, egui::pos2(10.0, 430.0)), Part::ArrowDown);
        assert_eq!(hit(&g, egui::pos2(10.0, g.thumb.center().y)), Part::Thumb);
        assert_eq!(hit(&g, egui::pos2(10.0, g.thumb.top() - 5.0)), Part::TrackAbove);
        assert_eq!(hit(&g, egui::pos2(10.0, g.thumb.bottom() + 5.0)), Part::TrackBelow);
    }

    #[test]
    fn arrows_step_one_line_and_track_one_page() {
        let (total, vis) = (337_662_998, 20);
        assert_eq!(step(Part::ArrowDown, 2304, total, vis, 20), 2305);
        assert_eq!(step(Part::ArrowUp, 2304, total, vis, 20), 2303);
        assert_eq!(step(Part::TrackBelow, 2304, total, vis, 20), 2324);
        assert_eq!(step(Part::TrackAbove, 2304, total, vis, 20), 2284);
        // Clamped at both ends.
        assert_eq!(step(Part::ArrowUp, 0, total, vis, 20), 0);
        assert_eq!(step(Part::TrackBelow, max_top(total, vis) - 3, total, vis, 20), max_top(total, vis));
    }

    #[test]
    fn thumb_drag_is_relative_and_fine_mode_is_per_line() {
        let (total, vis) = (337_662_998, 20);
        let g = geometry(bar(), 2304, total, vis);
        // No movement = no jump, wherever the thumb was grabbed.
        assert_eq!(drag_rows(&g, 2304, 0.0, false, total, vis), 2304);
        // Fine mode: 5 px = 5 lines, even on a 337 M-line file.
        assert_eq!(drag_rows(&g, 2304, 5.0, true, total, vis), 2309);
        assert_eq!(drag_rows(&g, 2304, -5.0, true, total, vis), 2299);
        // Coarse mode: the full span maps to the whole file.
        let span = g.track.height() - g.thumb.height();
        assert_eq!(drag_rows(&g, 0, span, false, total, vis), max_top(total, vis));
    }

    #[test]
    fn row_at_maps_track_ends() {
        let (total, vis) = (1_000_000, 20);
        let g = geometry(bar(), 0, total, vis);
        assert_eq!(row_at(&g, g.track.top(), total, vis), 0);
        assert_eq!(row_at(&g, g.track.bottom(), total, vis), max_top(total, vis));
    }
}
