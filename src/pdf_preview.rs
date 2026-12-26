//! Rasterise the actual attachment PDF, not a reconstruction from DOCX.
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, ColorImage, TextureHandle};
use hayro::{RenderCache, RenderSettings, hayro_interpret::InterpreterSettings, hayro_syntax::Pdf};
use std::{path::{Path, PathBuf}, sync::mpsc};

struct PageImage { pixels: Vec<u8>, size: [usize; 2], pages: usize }

fn render(path: &Path, index: usize) -> Result<PageImage> {
    ensure!(std::fs::metadata(path)?.len() <= 128 * 1024 * 1024, "PDF слишком большой для встроенного просмотра");
    let data = std::fs::read(path)?;
    let pdf = Pdf::new(data).map_err(|error| anyhow::anyhow!("Не удалось прочитать PDF: {error:?}"))?;
    let pages = pdf.pages().len();
    let page = pdf.pages().get(index).context("В PDF нет этой страницы")?;
    let (w, h) = page.render_dimensions();
    ensure!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0, "Неверный размер страницы PDF");
    let scale = (1800.0_f32 / w.max(h)).min(2.0);
    let settings = RenderSettings { x_scale: scale, y_scale: scale,
        bg_color: hayro::vello_cpu::color::palette::css::WHITE, ..Default::default() };
    let (width, height) = hayro::render_size(page, &settings);
    ensure!(width > 0 && height > 0, "Пустая страница PDF");
    let pixmap = hayro::render(page, &RenderCache::new(), &InterpreterSettings::default(), &settings);
    Ok(PageImage { pixels: pixmap.data_as_u8_slice().to_vec(), size: [width.into(), height.into()], pages })
}

#[derive(Default)]
pub struct PdfPreview {
    path: Option<PathBuf>,
    page: usize,
    pages: usize,
    texture: Option<TextureHandle>,
    task: Option<mpsc::Receiver<Result<PageImage>>>,
    error: Option<String>,
    zoom: Option<f32>,
}

impl PdfPreview {
    pub fn invalidate(&mut self) { *self = Self::default(); }

    fn load(&mut self, ctx: &egui::Context, path: &Path, page: usize) {
        self.path = Some(path.to_owned());
        self.page = page;
        self.texture = None;
        self.error = None;
        let path = path.to_owned();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        self.task = Some(receive);
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| render(&path, page))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Не удалось отобразить страницу PDF")));
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.path.as_deref() != Some(path) {
            self.pages = 0;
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
        ui.horizontal_wrapped(|ui| {
            let idle = self.task.is_none();
            if ui.add_enabled(idle && self.page > 0, egui::Button::new("‹ Назад")).clicked() {
                self.load(ui.ctx(), path, self.page - 1);
            }
            ui.label(format!("Страница {} / {}", self.page + 1, self.pages.max(1)));
            if ui.add_enabled(idle && self.page + 1 < self.pages, egui::Button::new("Далее ›")).clicked() {
                self.load(ui.ctx(), path, self.page + 1);
            }
            if ui.button("По ширине").clicked() { self.zoom = None; }
            if ui.button("−").clicked() { self.zoom = Some((self.zoom.unwrap_or(1.0) - 0.25).max(0.5)); }
            if ui.button("+").clicked() { self.zoom = Some((self.zoom.unwrap_or(1.0) + 0.25).min(2.5)); }
            if self.error.is_some() && ui.button("Повторить").clicked() { self.load(ui.ctx(), path, self.page); }
        });
        if self.task.is_some() { ui.spinner(); ui.label("Загружаю страницу PDF…"); }
        if let Some(error) = &self.error { ui.colored_label(crate::theme::ACCENT, error); }
        if let Some(texture) = &self.texture {
            let size = texture.size_vec2();
            let fit = (ui.available_width() / size.x).max(0.05);
            let scale = fit * self.zoom.unwrap_or(1.0);
            egui::ScrollArea::both().id_salt(("pdf_page", self.page)).max_height(680.0).show(ui, |ui| {
                ui.add(egui::Image::new(texture).fit_to_exact_size(size * scale).alt_text("Страница PDF-вложения"));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_pdf_can_be_rendered() -> Result<()> {
        let root = tempfile::tempdir()?;
        let docx = root.path().join("preview.docx");
        let pdf = root.path().join("preview.pdf");
        crate::office::make_text_fixture(&docx, "Проверка вложения")?;
        crate::office::Office::discover().strict_pdf(&docx, &pdf)?;
        let page = render(&pdf, 0)?;
        assert_eq!(page.pages, 1);
        assert_eq!(page.pixels.len(), page.size[0] * page.size[1] * 4);
        assert!(page.pixels.chunks_exact(4).any(|pixel| pixel[..3] != [255, 255, 255]));
        assert!(render(&pdf, 1).is_err());
        Ok(())
    }
}
