//! Rasterise the actual attachment PDF, not a reconstruction from DOCX.
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, ColorImage, TextureHandle, Vec2};
use crate::theme;
use hayro::{RenderCache, RenderSettings, hayro_interpret::InterpreterSettings, hayro_syntax::Pdf};
use std::{path::{Path, PathBuf}, sync::mpsc};

struct PageImage { pixels: Vec<u8>, size: [usize; 2], pages: usize }

fn render(path: &Path, index: usize, texture_limit: usize) -> Result<PageImage> {
    ensure!(std::fs::metadata(path)?.len() <= 128 * 1024 * 1024, "PDF слишком большой для встроенного просмотра");
    let data = std::fs::read(path)?;
    let pdf = Pdf::new(data).map_err(|error| anyhow::anyhow!("Не удалось прочитать PDF: {error:?}"))?;
    let pages = pdf.pages().len();
    let page = pdf.pages().get(index).context("В PDF нет этой страницы")?;
    let (w, h) = page.render_dimensions();
    ensure!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0, "Неверный размер страницы PDF");
    let cap = texture_limit.clamp(2, 3001) as f32 - 1.0; // allow for raster rounding
    let scale = (cap / w.max(h)).min(3.5);
    let settings = RenderSettings { x_scale: scale, y_scale: scale,
        bg_color: hayro::vello_cpu::color::palette::css::WHITE, ..Default::default() };
    let (width, height) = hayro::render_size(page, &settings);
    ensure!(width > 0 && height > 0, "Пустая страница PDF");
    let pixmap = hayro::render(page, &RenderCache::new(), &InterpreterSettings::default(), &settings);
    Ok(PageImage { pixels: pixmap.data_as_u8_slice().to_vec(), size: [width.into(), height.into()], pages })
}

#[derive(Clone, Copy, PartialEq, Default)]
enum ViewMode { #[default] FitPage, FitWidth, Zoom(f32) }

/// The default fits both dimensions, not only width. Padding keeps the page off viewport edges.
fn page_scale(image: Vec2, viewport: Vec2, mode: ViewMode) -> f32 {
    let room = (viewport - egui::vec2(48.0, 40.0)).max(egui::vec2(1.0, 1.0));
    let width = room.x / image.x.max(1.0);
    let whole = width.min(room.y / image.y.max(1.0));
    (match mode { ViewMode::FitPage => whole, ViewMode::FitWidth => width, ViewMode::Zoom(n) => whole * n }).max(0.001)
}

#[derive(Default)]
pub struct PdfPreview {
    path: Option<PathBuf>,
    page: usize,
    pages: usize,
    texture: Option<TextureHandle>,
    task: Option<mpsc::Receiver<Result<PageImage>>>,
    error: Option<String>,
    view: ViewMode,
}

impl PdfPreview {
    pub fn invalidate(&mut self) { *self = Self::default(); }

    #[cfg(test)]
    pub(crate) fn ready_for_snapshot(&self) -> bool { self.texture.is_some() && self.task.is_none() }

    fn load(&mut self, ctx: &egui::Context, path: &Path, page: usize) {
        self.path = Some(path.to_owned());
        self.page = page;
        self.texture = None;
        self.error = None;
        let path = path.to_owned();
        let limit = ctx.input(|i| i.max_texture_side);
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        self.task = Some(receive);
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| render(&path, page, limit))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Не удалось отобразить страницу PDF")));
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.path.as_deref() != Some(path) {
            self.pages = 0;
            self.view = ViewMode::FitPage;
            self.load(ui.ctx(), path, 0);
        }
        if let Some(task) = &self.task {
            match task.try_recv() {
                Ok(result) => {
                    self.task = None;
                    match result {
                        Ok(img) => {
                            self.pages = img.pages;
                            self.texture = Some(ui.ctx().load_texture("attachment_pdf",
                                ColorImage::from_rgba_premultiplied(img.size, &img.pixels), egui::TextureOptions::LINEAR));
                        }
                        Err(error) => self.error = Some(format!("{error:#}")),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.task = None;
                    self.error = Some("Просмотр PDF прерван".into());
                }
                Err(mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        // A finite preview panel owns the toolbar and the scrollable document independently.
        egui::TopBottomPanel::top("pdf_toolbar").frame(egui::Frame::new().fill(theme::SURFACE)
            .inner_margin(egui::Margin::symmetric(12, 4))).show_inside(ui, |ui| {
            ui.spacing_mut().interact_size.y = 30.0;
            ui.spacing_mut().button_padding.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
                let idle = self.task.is_none();
                if ui.add_enabled(idle && self.page > 0, egui::Button::new("‹")).on_hover_text("Предыдущая страница").clicked() {
                    self.load(ui.ctx(), path, self.page - 1);
                }
                ui.label(format!("{} / {}", self.page + 1, self.pages.max(1)));
                if ui.add_enabled(idle && self.page + 1 < self.pages, egui::Button::new("›")).on_hover_text("Следующая страница").clicked() {
                    self.load(ui.ctx(), path, self.page + 1);
                }
                ui.separator();
                if theme::tab(ui, self.view == ViewMode::FitPage, "Целая страница").clicked() { self.view = ViewMode::FitPage; }
                if theme::tab(ui, self.view == ViewMode::FitWidth, "По ширине").clicked() { self.view = ViewMode::FitWidth; }
                let current = match self.view { ViewMode::Zoom(n) => n, _ => 1.0 };
                if ui.button("−").on_hover_text("Уменьшить").clicked() { self.view = ViewMode::Zoom((current / 1.25).max(0.35)); }
                if ui.button("+").on_hover_text("Увеличить").clicked() { self.view = ViewMode::Zoom((current * 1.25).min(4.0)); }
                if let ViewMode::Zoom(n) = self.view { ui.label(format!("{:.0}%", n * 100.0)); }
                if self.error.is_some() && ui.button("Повторить").clicked() { self.load(ui.ctx(), path, self.page); }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::DESK)).show_inside(ui, |ui| {
            let viewport = ui.available_size();
            // Deliberately reserve the entire viewer rectangle even before a PDF finishes loading.
            if self.task.is_some() || self.error.is_some() || self.texture.is_none() {
                ui.allocate_ui_with_layout(viewport, egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                    ui.vertical_centered(|ui| {
                        if self.task.is_some() { ui.spinner(); ui.label("Загружаем PDF…"); }
                        else if let Some(error) = &self.error { ui.colored_label(theme::ERROR, error); }
                        else { ui.label("Нет страницы для отображения"); }
                    });
                });
                return;
            }
            if let Some(texture) = &self.texture {
                let pixels = texture.size_vec2();
                let scale = page_scale(pixels, viewport, self.view);
                let draw_size = pixels * scale;
                let draw = |ui: &mut egui::Ui, content: Vec2| {
                    let (surface, _) = ui.allocate_exact_size(content, egui::Sense::hover());
                    let paper = egui::Rect::from_center_size(surface.center(), draw_size);
                    ui.painter().rect_filled(paper.translate(egui::vec2(0.0, 4.0)).expand(1.0), 2,
                        egui::Color32::from_rgba_unmultiplied(25, 41, 65, 36));
                    ui.painter().rect_filled(paper, 1, egui::Color32::WHITE);
                    ui.put(paper, egui::Image::new(texture).fit_to_exact_size(draw_size).alt_text("Страница PDF-вложения"));
                    ui.painter().rect_stroke(paper, 1, egui::Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Outside);
                };
                if self.view == ViewMode::FitPage {
                    // No scrollbars are necessary when the page is fitted to the visible area.
                    draw(ui, viewport);
                } else {
                    egui::ScrollArea::both().id_salt(("pdf_canvas", path, self.page))
                        .auto_shrink([false, false]).show(ui, |ui| {
                            let content = (viewport - egui::vec2(16.0, 16.0)).max(draw_size + egui::vec2(36.0, 32.0));
                            draw(ui, content);
                        });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_fit_keeps_portrait_and_landscape_fully_visible() {
        for viewport in [egui::vec2(530.0, 420.0), egui::vec2(1500.0, 800.0)] {
            for size in [egui::vec2(1000.0, 1414.0), egui::vec2(1414.0, 1000.0)] {
                let drawn = size * page_scale(size, viewport, ViewMode::FitPage);
                assert!(drawn.x <= viewport.x - 47.0 && drawn.y <= viewport.y - 39.0);
            }
        }
    }
    #[test]
    fn generated_pdf_can_be_rendered() -> Result<()> {
        let root = tempfile::tempdir()?;
        let docx = root.path().join("preview.docx");
        let pdf = root.path().join("preview.pdf");
        crate::office::make_text_fixture(&docx, "Проверка вложения")?;
        crate::office::Office::discover().strict_pdf(&docx, &pdf)?;
        let page = render(&pdf, 0, 4096)?;
        assert_eq!(page.pages, 1);
        assert_eq!(page.pixels.len(), page.size[0] * page.size[1] * 4);
        assert!(page.pixels.chunks_exact(4).any(|pixel| pixel[..3] != [255, 255, 255]));
        assert!(page.size[0].max(page.size[1]) > 2048);
        let low = render(&pdf, 0, 2048)?;
        assert!(low.size[0].max(low.size[1]) <= 2048);
        assert!(render(&pdf, 1, 4096).is_err());
        Ok(())
    }
}
