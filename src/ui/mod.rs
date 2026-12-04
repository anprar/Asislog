// English comments: UI module re-exports.

pub mod dialogs;
pub mod fonts;
pub mod icons;
pub mod results;
pub mod status;
pub mod theme;
pub mod viewer;
pub mod vscroll;

/// Raw mouse-wheel delta of THIS frame in points (egui 0.38 removed
/// `InputState::raw_scroll_delta`). Summed straight from the events, so it
/// is the undecayed input only — `smooth_scroll_delta` is an easing echo
/// of the same events and would scroll twice / keep drifting.
/// Lines use egui's native line speed (40 pt), pages the viewport height.
pub fn raw_wheel(i: &egui::InputState) -> egui::Vec2 {
    let page_h = i.viewport_rect().height();
    i.events
        .iter()
        .filter_map(|e| match e {
            egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                egui::MouseWheelUnit::Point => *delta,
                egui::MouseWheelUnit::Line => *delta * 40.0,
                egui::MouseWheelUnit::Page => *delta * page_h,
            }),
            _ => None,
        })
        .fold(egui::Vec2::ZERO, |a, b| a + b)
}
