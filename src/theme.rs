use eframe::egui::{self, Color32, CornerRadius, FontId, Frame, RichText, Stroke, TextStyle, Ui, vec2};
use serde::{Deserialize, Serialize};

pub const INK: Color32 = Color32::from_rgb(24, 35, 52);
pub const MUTED: Color32 = Color32::from_rgb(78, 91, 112);
pub const CANVAS: Color32 = Color32::from_rgb(239, 243, 248);
pub const SURFACE: Color32 = Color32::WHITE;
pub const SOFT: Color32 = Color32::from_rgb(245, 248, 252);
pub const DESK: Color32 = Color32::from_rgb(220, 227, 237);
pub const ERROR: Color32 = Color32::from_rgb(154, 37, 49);
pub const ERROR_BG: Color32 = Color32::from_rgb(255, 232, 235);
pub const NAV: Color32 = Color32::from_rgb(249, 251, 254);
pub const LINE: Color32 = Color32::from_rgb(211, 220, 232);
pub const ACCENT: Color32 = Color32::from_rgb(37, 75, 171);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(25, 55, 133);
pub const PEACH: Color32 = Color32::from_rgb(224, 234, 255);
pub const GREEN: Color32 = Color32::from_rgb(21, 100, 66);
pub const GREEN_BG: Color32 = Color32::from_rgb(221, 246, 232);
pub const AMBER: Color32 = Color32::from_rgb(128, 71, 8);
pub const AMBER_BG: Color32 = Color32::from_rgb(255, 239, 208);

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(windows) = std::env::var_os("WINDIR")
        && let Ok(font) = std::fs::read(std::path::PathBuf::from(windows).join("Fonts/segoeui.ttf")) {
        fonts.font_data.insert("Segoe UI".into(), egui::FontData::from_owned(font).into());
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "Segoe UI".into());
        fonts.families.entry(egui::FontFamily::Monospace).or_default().push("Segoe UI".into());
    }
    ctx.set_fonts(fonts);
}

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
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(29.0));
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.5));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.5));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(13.0));
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(14.0));
        style.spacing.item_spacing = vec2(10.0, 8.0);
        style.spacing.button_padding = vec2(13.0, 8.0);
        style.spacing.interact_size = vec2(32.0, 36.0);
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
            widgets.corner_radius = CornerRadius::same(7);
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
    Frame::new().fill(color).stroke(Stroke::new(1.0_f32, line)).corner_radius(11)
        .inner_margin(14).show(ui, |ui| {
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
        ui.add_enabled(enabled, egui::Button::new(label).corner_radius(7))
    }).inner
}

pub fn tab(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        visuals.selection.bg_fill = ACCENT;
        visuals.selection.stroke = Stroke::new(1.0_f32, SURFACE);
        let text = if selected { RichText::new(label).color(SURFACE).strong() } else { RichText::new(label) };
        let clicked = ui.add(egui::Button::new(text).selected(selected).corner_radius(7));
        clicked.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, label));
        if clicked.has_focus() {
            ui.painter().rect_stroke(clicked.rect.expand(2.0), 13, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Outside);
        }
        clicked
    }).inner
}

pub fn status(ui: &mut Ui, label: &str, foreground: Color32, background: Color32) {
    Frame::new().fill(background).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| ui.label(RichText::new(label).strong().color(foreground)));
}

/// A panel with a finite viewport. The child scroll areas own their scrolling.
pub fn panel_frame(color: Color32) -> Frame {
    Frame::new().fill(color).stroke(Stroke::new(1.0_f32, LINE)).inner_margin(egui::Margin::same(14))
}

/// Filled navigation row with a generous hit target and a distinct selected state.
pub fn navigation_row(ui: &mut Ui, selected: bool, label: &str, detail: &str) -> egui::Response {
    let width = ui.available_width().max(80.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), egui::Sense::click());
    let fill = if selected { PEACH } else if response.hovered() { SOFT } else { NAV };
    ui.painter().rect_filled(rect, 7, fill);
    if selected { ui.painter().rect_filled(egui::Rect::from_min_size(rect.left_top() + vec2(0.0, 7.0), vec2(3.0, 38.0)), 1, ACCENT); }
    let fg = if selected { ACCENT } else { INK };
    ui.painter().text(rect.left_top() + vec2(13.0, 10.0), egui::Align2::LEFT_TOP, label, FontId::proportional(16.0), fg);
    ui.painter().text(rect.left_top() + vec2(13.0, 32.0), egui::Align2::LEFT_TOP, detail, FontId::proportional(12.0), MUTED);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, label));
    if response.has_focus() { ui.painter().rect_stroke(rect, 7, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Inside); }
    response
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
