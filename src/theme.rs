use eframe::egui::{self, Color32, CornerRadius, FontId, Frame, RichText, Stroke, TextStyle, Ui, vec2};
use serde::{Deserialize, Serialize};

pub const INK: Color32 = Color32::from_rgb(35, 38, 34);
pub const MUTED: Color32 = Color32::from_rgb(87, 90, 83);
pub const CANVAS: Color32 = Color32::from_rgb(244, 243, 240);
pub const SURFACE: Color32 = Color32::WHITE;
pub const SOFT: Color32 = Color32::from_rgb(249, 248, 246);
pub const LINE: Color32 = Color32::from_rgb(222, 222, 214);
pub const ACCENT: Color32 = Color32::from_rgb(175, 55, 27);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(149, 44, 21);
pub const PEACH: Color32 = Color32::from_rgb(255, 233, 223);
pub const GREEN: Color32 = Color32::from_rgb(27, 98, 64);
pub const GREEN_BG: Color32 = Color32::from_rgb(225, 245, 231);
pub const AMBER: Color32 = Color32::from_rgb(115, 68, 0);
pub const AMBER_BG: Color32 = Color32::from_rgb(254, 241, 210);

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Appearance {
    pub zoom: u16,
    pub high_contrast: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { zoom: 100, high_contrast: false }
    }
}

impl Appearance {
    pub fn apply(self, ctx: &egui::Context) {
        let mut style = (*ctx.style()).clone();
        let inset = if self.high_contrast { Color32::from_gray(238) } else { SOFT };
        let line = if self.high_contrast { Color32::from_gray(105) } else { LINE };
        let text = if self.high_contrast { Color32::BLACK } else { INK };
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(27.0));
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.5));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(13.0));
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(14.0));
        style.spacing.item_spacing = vec2(9.0, 9.0);
        style.spacing.button_padding = vec2(13.0, 7.0);
        style.spacing.interact_size = vec2(32.0, 34.0);
        style.spacing.indent = 21.0;
        style.spacing.slider_width = 140.0;
        style.spacing.text_edit_width = 260.0;
        style.spacing.scroll.bar_width = 10.0;
        style.spacing.scroll.floating = false;
        style.visuals = egui::Visuals::light();
        style.visuals.panel_fill = CANVAS;
        style.visuals.window_fill = SURFACE;
        style.visuals.faint_bg_color = inset;
        style.visuals.extreme_bg_color = SURFACE;
        style.visuals.window_corner_radius = CornerRadius::same(16);
        style.visuals.menu_corner_radius = CornerRadius::same(11);
        style.visuals.window_stroke = Stroke::new(1.0_f32, line);
        style.visuals.override_text_color = None;
        style.visuals.selection.bg_fill = PEACH;
        style.visuals.selection.stroke = Stroke::new(2.0_f32, ACCENT);
        style.visuals.hyperlink_color = ACCENT;
        for widgets in [
            &mut style.visuals.widgets.noninteractive,
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            widgets.corner_radius = CornerRadius::same(9);
            widgets.bg_fill = SURFACE;
            widgets.weak_bg_fill = SURFACE;
            widgets.fg_stroke = Stroke::new(1.0_f32, text);
            widgets.bg_stroke = Stroke::new(1.0_f32, line);
            widgets.expansion = 0.0;
        }
        style.visuals.widgets.hovered.bg_fill = inset;
        style.visuals.widgets.hovered.weak_bg_fill = inset;
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, MUTED);
        style.visuals.widgets.active.bg_stroke = Stroke::new(2.0_f32, ACCENT);
        style.visuals.widgets.open.bg_stroke = Stroke::new(2.0_f32, ACCENT);
        ctx.set_style(style);
        ctx.set_zoom_factor(f32::from(self.zoom.clamp(85, 150)) / 100.0);
    }
}

pub fn page(ui: &mut Ui, title: &str, description: impl Into<String>) {
    ui.heading(RichText::new(title).strong().color(INK));
    ui.label(RichText::new(description.into()).color(MUTED));
    ui.add_space(8.0);
}

pub fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    surface(ui, SURFACE, content)
}

pub fn surface<R>(ui: &mut Ui, color: Color32, content: impl FnOnce(&mut Ui) -> R) -> R {
    let line = ui.visuals().widgets.inactive.bg_stroke.color;
    Frame::new().fill(color).stroke(Stroke::new(1.0_f32, line)).corner_radius(17)
        .inner_margin(17).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui)
        }).inner
}

pub fn primary(ui: &mut Ui, enabled: bool, label: impl Into<egui::WidgetText>) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals.widgets;
        visuals.inactive.weak_bg_fill = ACCENT;
        visuals.inactive.fg_stroke = Stroke::new(1.0_f32, SURFACE);
        visuals.inactive.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.hovered.weak_bg_fill = ACCENT_HOVER;
        visuals.hovered.fg_stroke = Stroke::new(1.0_f32, SURFACE);
        visuals.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_HOVER);
        visuals.active.weak_bg_fill = ACCENT_HOVER;
        visuals.active.fg_stroke = Stroke::new(1.0_f32, SURFACE);
        visuals.active.bg_stroke = Stroke::new(2.0_f32, INK);
        ui.add_enabled(enabled, egui::Button::new(label).corner_radius(11))
    }).inner
}

pub fn tab(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        visuals.selection.bg_fill = INK;
        visuals.selection.stroke = Stroke::new(1.0_f32, SURFACE);
        let text = if selected { RichText::new(label).color(SURFACE).strong() } else { RichText::new(label) };
        let clicked = ui.add(egui::Button::new(text).selected(selected).corner_radius(12));
        clicked.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, label));
        if clicked.has_focus() {
            ui.painter().rect_stroke(clicked.rect.expand(2.0), 13, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Outside);
        }
        clicked
    }).inner
}

pub fn status(ui: &mut Ui, label: &str, foreground: Color32, background: Color32) {
    Frame::new().fill(background).corner_radius(12).inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| ui.label(RichText::new(label).strong().color(foreground)));
}

pub fn empty<R>(ui: &mut Ui, title: &str, detail: &str, action: impl FnOnce(&mut Ui) -> R) -> R {
    card(ui, |ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(19.0).strong());
        ui.label(RichText::new(detail).color(MUTED));
        ui.add_space(6.0);
        let action = action(ui);
        ui.add_space(8.0);
        action
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    #[test]
    fn text_colors_have_readable_contrast() {
        for (text, background) in [(INK, CANVAS), (MUTED, CANVAS), (MUTED, PEACH),
            (SURFACE, ACCENT), (SURFACE, ACCENT_HOVER), (SURFACE, INK), (ACCENT, PEACH),
            (AMBER, AMBER_BG), (GREEN, GREEN_BG)] {
            let (a, b) = (luminance(text), luminance(background));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= 4.5, "{text:?} against {background:?} = {ratio:.2}");
        }
    }
}
