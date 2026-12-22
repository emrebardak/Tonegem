//! Small custom-drawn widgets of the main window. Colors and sizes come from theme.rs.

use crate::theme::{self, icon};
use eframe::egui::{
    self, pos2, vec2, Align2, Button, Color32, FontId, Image, Rect, Response, RichText, Role, Sense, Slider, Stroke,
    StrokeKind, Ui, WidgetInfo,
};
use std::ops::RangeInclusive;

/// Tell screen readers about a custom-drawn button, and show keyboard focus.
fn describe(ui: &Ui, r: &Response, selected: bool, label: &str) {
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
    if r.has_focus() {
        ui.painter().rect_stroke(r.rect, 6.0, Stroke::new(2.0, theme::accent(ui)), StrokeKind::Inside);
    }
}

/// Sidebar entry over the full width.
pub fn nav_item(ui: &mut Ui, icon: &str, text: &str, active: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    if active || r.hovered() {
        ui.painter().rect_filled(rect, 6.0, theme::RAISED);
    }
    let font = FontId::new(14.0, if active { theme::bold() } else { egui::FontFamily::Proportional });
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, icon, FontId::proportional(18.0), theme::TEXT);
    painter.text(rect.left_center() + vec2(37.0, 0.0), Align2::LEFT_CENTER, text, font, theme::TEXT);
    describe(ui, &r, active, text);
    r
}

/// Paint a cover into `rect`; without a cover, the start of `name`.
pub fn cover(ui: &Ui, rect: Rect, uri: Option<&str>, name: &str, radius: f32) {
    match uri {
        Some(uri) => Image::new(uri).corner_radius(radius).paint_at(ui, rect),
        None => {
            ui.painter().rect_filled(rect, radius, theme::RAISED);
            let start: String = name.chars().take(2).collect();
            let font = FontId::new(rect.height() * 0.36, theme::bold());
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, start, font, theme::TEXT);
        }
    }
}

/// Playlist block: square cover, framed when its list is open. Name on hover.
pub fn cover_tile(ui: &Ui, rect: Rect, id: egui::Id, uri: Option<&str>, name: &str, active: bool) -> Response {
    let r = ui.interact(rect, id, Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        cover(ui, rect, uri, name, 4.0);
        // Frames only: Spotify doesn't allow drawing over the artwork.
        if active {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(3.0, theme::accent(ui)), StrokeKind::Outside);
        } else if r.hovered() {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(2.0, theme::TEXT_DIM), StrokeKind::Outside);
        }
    }
    describe(ui, &r, active, name);
    r.on_hover_text(name)
}

/// Square cell size and columns for blocks of about 60 points in `width`.
pub fn grid(width: f32, gap: f32) -> (usize, f32) {
    let columns = (((width + gap) / (56.0 + gap)) as usize).max(2);
    (columns, (width - gap * (columns - 1) as f32) / columns as f32)
}

/// Icon without a background (shown on hover). Accent colored when `on`.
pub fn icon_button(ui: &mut Ui, icon: &str, on: bool, tip: &str) -> Response {
    icon_text_button(ui, RichText::new(icon), on, tip)
}

/// Same with a filled icon.
pub fn filled_icon_button(ui: &mut Ui, icon: &str, on: bool, tip: &str) -> Response {
    icon_text_button(ui, icon::filled(icon), on, tip)
}

fn icon_text_button(ui: &mut Ui, text: RichText, on: bool, tip: &str) -> Response {
    let color = if on { theme::accent(ui) } else { theme::TEXT };
    let r = ui.add(Button::new(text.size(18.0).color(color)).min_size(vec2(28.0, 28.0)).corner_radius(6.0));
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, tip));
    r.on_hover_text(tip)
}

/// Round play/pause button filling `rect`. Drawn by hand, so the symbol is exactly centered.
pub fn play_button(ui: &Ui, rect: Rect, id: &str, fill: Color32, playing: bool) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let (c, size) = (rect.center(), rect.width());
    let fill = if r.hovered() { fill.lerp_to_gamma(Color32::WHITE, 0.2) } else { fill };
    let painter = ui.painter();
    painter.circle_filled(c, size / 2.0, fill);
    if playing {
        for side in [-1.0, 1.0] {
            let bar = Rect::from_center_size(c + vec2(side * size * 0.1, 0.0), vec2(size * 0.11, size * 0.36));
            painter.rect_filled(bar, 1.0, theme::BG);
        }
    } else {
        // Centered by its center of mass: by its box, it would look too far left.
        let half = size * 0.2;
        let (left, right) = (c.x - half * 0.58, c.x + half * 1.16);
        let points = vec![pos2(left, c.y - half), pos2(right, c.y), pos2(left, c.y + half)];
        painter.add(egui::Shape::convex_polygon(points, theme::BG, Stroke::NONE));
    }
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, if playing { "Pause" } else { "Play" }));
    if r.has_focus() {
        painter.circle_stroke(c, size / 2.0 + 2.0, Stroke::new(2.0, theme::TEXT));
    }
    r
}

/// Thin slider, filled with the accent color up to the handle.
pub fn slider(ui: &mut Ui, value: &mut f32, range: RangeInclusive<f32>, width: f32) -> Response {
    ui.scope(|ui| {
        let accent = theme::accent(ui);
        let style = ui.style_mut();
        style.spacing.slider_width = width;
        style.spacing.slider_rail_height = 4.0;
        style.spacing.interact_size.y = 15.0;
        style.visuals.selection.bg_fill = accent;
        ui.add(Slider::new(value, range).show_value(false).trailing_fill(true))
    })
    .inner
}

/// Rectangle of block `i` in a grid starting at `origin`.
pub fn cell(origin: egui::Pos2, i: usize, columns: usize, size: f32, gap: f32) -> Rect {
    let (column, row) = ((i % columns) as f32, (i / columns) as f32);
    Rect::from_min_size(pos2(origin.x + column * (size + gap), origin.y + row * (size + gap)), vec2(size, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_fill_the_width() {
        let (columns, size) = grid(204.0, 8.0);
        assert_eq!(columns, 3);
        let last = cell(pos2(0.0, 0.0), 5, columns, size, 8.0); // third block of the second row
        assert!((last.right() - 204.0).abs() < 0.01 && last.top() == size + 8.0);
        assert_eq!(grid(40.0, 8.0).0, 2);
    }
}
