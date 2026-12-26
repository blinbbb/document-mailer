//! In-app paginated DOCX editing. WordCraft maintains the document model, formatting and undo.
use crate::{office, theme};
use anyhow::{Context, Result};
use eframe::egui::{self, ColorImage, TextureHandle};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Write, path::{Path, PathBuf}};
use wordcraft_engine::Session;

pub enum EditorAction { Save, Cancel }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum DocumentZoom { #[default] Comfort, Width, Page, Percent(f32) }
impl DocumentZoom {
    pub fn scale(self, logical: egui::Vec2, viewport: egui::Vec2) -> f32 {
        let fit_width = (viewport.x-42.0).max(1.0)/logical.x.max(1.0);
        let fit_page = fit_width.min((viewport.y-38.0).max(1.0)/logical.y.max(1.0));
        match self { Self::Comfort => fit_width.min(1.75), Self::Width => fit_width, Self::Page => fit_page, Self::Percent(n) => n }.max(0.01)
    }
    pub fn toolbar(&mut self, ui:&mut egui::Ui, displayed:f32) {
        if theme::tab(ui,*self==Self::Comfort,"Удобный").clicked() { *self=Self::Comfort; }
        if theme::tab(ui,*self==Self::Width,"По ширине").clicked() { *self=Self::Width; }
        if theme::tab(ui,*self==Self::Page,"Целая страница").clicked() { *self=Self::Page; }
        if ui.button("−").on_hover_text("Уменьшить").clicked() { *self=Self::Percent((displayed/1.25).clamp(0.25,4.0)); }
        ui.label(format!("{:.0}%", displayed*100.0));
        if ui.button("+").on_hover_text("Увеличить").clicked() { *self=Self::Percent((displayed*1.25).clamp(0.25,4.0)); }
    }
}

pub struct DocEditor {
    session: Session,
    source: PathBuf,
    page: usize,
    image: Option<TextureHandle>,
    error: Option<String>,
    zoom: DocumentZoom,
    displayed_scale: f32,
    font_size: f32,
    font_name: String,
    drag_start: Option<egui::Vec2>,
    confirm_cancel: bool,
    image_failed: bool,
    fields: Vec<(String, String, usize)>,
    field: usize,
    bindings: BTreeMap<String, usize>,
}

impl DocEditor {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self { session: office::open_word(path)?, source: path.to_owned(), page: 0,
            image: None, error: None, zoom: DocumentZoom::default(), displayed_scale:1.0, font_size: 12.0, font_name: "Times New Roman".into(), drag_start: None, confirm_cancel: false,
            image_failed: false, fields: Vec::new(), field: 0, bindings: BTreeMap::new() })
    }

    pub fn set_fields(&mut self, fields: Vec<(String, String, usize)>) { self.fields = fields; }

    pub fn set_error(&mut self, error: &anyhow::Error) { self.error=Some(format!("{error:#}")); }

    pub fn bindings(&self) -> &BTreeMap<String, usize> { &self.bindings }

    pub fn save(&mut self) -> Result<()> {
        let result = self.save_atomic();
        if let Err(error) = &result { self.session.dirty = true; self.error = Some(format!("{error:#}")); }
        result
    }

    fn save_atomic(&mut self) -> Result<()> {
        // Export into a separate file first. The original remains intact if WordCraft fails.
        let parent = self.source.parent().context("У DOCX нет папки")?;
        let folder = tempfile::tempdir_in(parent)?;
        let output = folder.path().join("edited.docx");
        // WordCraft only accepts strict for PDF/PNG exports; DOCX is validated by reopening it.
        office::word_command(&mut self.session, "file.save", &json!({"path": output}))?;
        office::open_word(&output).context("Не удалось прочитать сохранённый DOCX")?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let mut source = std::fs::File::open(output)?;
        std::io::copy(&mut source, &mut staged)?;
        staged.flush()?;
        staged.as_file().sync_all()?;
        staged.persist(&self.source).context("Не удалось сохранить DOCX. Закройте файл в другом редакторе.")?;
        self.session.path = Some(self.source.clone());
        self.session.dirty = false;
        Ok(())
    }

    fn command(&mut self, command: &str, params: Value, follow_caret: bool) {
        let previous_page = self.page;
        match office::word_command(&mut self.session, command, &params) {
            Ok(_) => {
                self.error = None;
                if follow_caret {
                    let layout = self.session.layout();
                    if let Some(caret) = layout.caret_on(&self.session.sel.focus, self.session.page_hint) {
                        self.page = caret.page;
                    }
                }
                if previous_page != self.page || !(command.starts_with("caret.") || command.starts_with("select.")) {
                    self.image = None;
                    self.image_failed = false;
                }
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn render(&mut self, ctx: &egui::Context) {
        let pages = self.session.layout().pages.len();
        self.page = self.page.min(pages.saturating_sub(1));
        let result = office::render_word_page(&mut self.session, self.page).and_then(|bytes| {
            let image = image::load_from_memory(&bytes)?.into_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            Ok(ctx.load_texture("doc_editor_page", ColorImage::from_rgba_unmultiplied(size, image.as_raw()), egui::TextureOptions::LINEAR))
        });
        match result { Ok(image) => self.image = Some(image), Err(error) => { self.error = Some(format!("{error:#}")); self.image_failed = true; } }
    }

    fn input(&mut self, ui: &egui::Ui) {
        for event in ui.input(|input| input.events.clone()) {
            match event {
                egui::Event::Text(text) if !text.is_empty() => self.command("text.insert", json!({"text": text, "raw": true}), true),
                egui::Event::Paste(text) => self.command("edit.pasteText", json!({"text": text}), true),
                egui::Event::Copy => ui.ctx().copy_text(self.session.selected_text()),
                egui::Event::Cut => {
                    if !self.session.sel.is_collapsed() {
                        ui.ctx().copy_text(self.session.selected_text());
                        self.command("text.delete", json!({}), true);
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    use egui::Key::*;
                    let cmd = match (key, modifiers.command) {
                        (A, true) => Some("select.all"), (Z, true) if modifiers.shift => Some("edit.redo"),
                        (Z, true) => Some("edit.undo"), (Y, true) => Some("edit.redo"),
                        (B, true) => Some("format.bold"), (I, true) => Some("format.italic"), (U, true) => Some("format.underline"),
                        (ArrowLeft, true) => Some("caret.wordLeft"), (ArrowRight, true) => Some("caret.wordRight"),
                        (ArrowLeft, false) => Some("caret.left"), (ArrowRight, false) => Some("caret.right"),
                        (ArrowUp, false) => Some("caret.up"), (ArrowDown, false) => Some("caret.down"),
                        (Home, true) => Some("caret.docStart"), (End, true) => Some("caret.docEnd"),
                        (Home, false) => Some("caret.home"), (End, false) => Some("caret.end"),
                        (Backspace, true) => Some("text.deleteWordBack"), (Delete, true) => Some("text.deleteWordForward"),
                        (Backspace, false) => Some("text.backspace"), (Delete, false) => Some("text.delete"),
                        (Enter, false) if modifiers.shift => Some("text.lineBreak"), (Enter, false) => Some("text.newParagraph"),
                        _ => None,
                    };
                    if let Some(cmd) = cmd { self.command(cmd, json!({"extend": modifiers.shift}), true); }
                }
                _ => {}
            }
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<EditorAction> {
        let mut action = if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            Some(EditorAction::Save)
        } else { None };
        let title = self.source.file_name().unwrap_or_default().to_string_lossy().into_owned();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::SURFACE)
            .inner_margin(egui::Margin::same(12))).show(ctx, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.heading("Редактор DOCX");
                    ui.label(egui::RichText::new(&title).color(theme::MUTED));
                    if self.session.dirty { theme::status(ui, "Не сохранено", theme::AMBER, theme::AMBER_BG); }
                });
                if theme::primary(ui, true, "Сохранить правки").clicked() { action = Some(EditorAction::Save); }
                if ui.button("← Закрыть").clicked() {
                    if self.session.dirty { self.confirm_cancel = true; } else { action = Some(EditorAction::Cancel); }
                }
            });
            if self.confirm_cancel {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(theme::ACCENT, "Закрыть без сохранения?");
                    if ui.button("Отбросить правки").clicked() { action = Some(EditorAction::Cancel); }
                    if ui.button("Продолжить редактирование").clicked() { self.confirm_cancel = false; }
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for (label, cmd) in [("Отменить", "edit.undo"), ("Повторить", "edit.redo"), ("Жирный", "format.bold"),
                    ("Курсив", "format.italic"), ("Подчеркнуть", "format.underline")] {
                    if ui.button(label).clicked() { self.command(cmd, json!({}), true); }
                }
                ui.add(egui::DragValue::new(&mut self.font_size).range(6.0..=96.0).suffix(" пт"));
                if ui.button("Размер").clicked() { self.command("format.size", json!({"size": self.font_size}), true); }
                ui.separator();
                self.zoom.toolbar(ui,self.displayed_scale);
                let pages = self.session.layout().pages.len();
                if ui.add_enabled(self.page > 0, egui::Button::new("‹")).clicked() { self.page -= 1; self.image = None; self.image_failed = false; }
                ui.label(format!("{} / {}", self.page + 1, pages.max(1)));
                if ui.add_enabled(self.page + 1 < pages, egui::Button::new("›")).clicked() { self.page += 1; self.image = None; self.image_failed = false; }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Шрифт");
                ui.add(egui::TextEdit::singleline(&mut self.font_name).desired_width(150.0));
                if ui.button("Применить").clicked() && !self.font_name.trim().is_empty() {
                    self.command("format.font", json!({"name": self.font_name.trim()}), true);
                }
                for (label, cmd) in [("Слева", "para.alignLeft"), ("По центру", "para.alignCenter"), ("Справа", "para.alignRight")] {
                    if ui.button(label).clicked() { self.command(cmd, json!({}), true); }
                }
            });
            if !self.fields.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Поле из таблицы");
                    egui::ComboBox::from_id_salt("editor_merge_field").selected_text(&self.fields[self.field].0).show_ui(ui, |ui| {
                        for (index, (label, _, _)) in self.fields.iter().enumerate() {
                            ui.selectable_value(&mut self.field, index, label);
                        }
                    });
                    if ui.button("Вставить поле вместо выделения / в курсор").clicked() {
                        let (_, tag, column) = self.fields[self.field].clone();
                        self.command("text.insert", json!({"text": tag, "raw": true}), true);
                        if self.error.is_none() { self.bindings.insert(tag, column); }
                    }
                });
            }
            ui.label("Щёлкните на странице и печатайте. Выделение мышью, стрелки и Ctrl+C/V/X/Z работают в редакторе.");
            if self.image.is_none() && !self.image_failed { self.render(ui.ctx()); }
            if let Some(error) = &self.error { ui.colored_label(theme::ACCENT, error); }
            if self.image_failed && ui.button("Повторить просмотр страницы").clicked() { self.image_failed = false; self.error = None; }
            if let Some(image) = self.image.clone() {
                let size = image.size_vec2()/office::WORD_RENDER_SCALE;
                let viewport = ui.available_size().max(egui::vec2(1.0,1.0));
                let scale = self.zoom.scale(size,viewport);
                self.displayed_scale = scale;
                let drawn = size * scale;
                egui::Frame::new().fill(theme::DESK).show(ui, |ui| {
                egui::ScrollArea::both().id_salt("doc_editor_canvas").auto_shrink([false, false]).max_height(viewport.y).show(ui, |ui| {
                    let (surface, _) = ui.allocate_exact_size((viewport-egui::vec2(14.0,14.0)).max(drawn + egui::vec2(24.0,24.0)), egui::Sense::hover());
                    let paper = egui::Rect::from_center_size(surface.center(), drawn);
                    ui.painter().rect_filled(paper.translate(egui::vec2(0.0, 3.0)), 1, theme::LINE);
                    let response = ui.put(paper, egui::Image::new(&image).fit_to_exact_size(drawn).sense(egui::Sense::click_and_drag())
                        .alt_text("Редактируемая страница DOCX"));
                    let point = |pos: egui::Pos2| (response.rect.clamp(pos) - response.rect.min) / scale;
                    if response.clicked() && let Some(pos) = response.interact_pointer_pos() {
                        response.request_focus();
                        let p = point(pos);
                        self.command("caret.set", json!({"page": self.page, "x": p.x, "y": p.y,
                            "extend": ui.input(|i| i.modifiers.shift)}), false);
                    }
                    if response.drag_started() && let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                        response.request_focus();
                        let p = point(start);
                        self.drag_start = Some(p);
                        self.command("caret.set", json!({"page": self.page, "x": p.x, "y": p.y}), false);
                    }
                    if (response.dragged() || response.drag_stopped()) && self.drag_start.is_some()
                        && let Some(pos) = response.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
                        let p = point(pos);
                        self.command("caret.set", json!({"page": self.page, "x": p.x, "y": p.y, "extend": true}), false);
                    }
                    if response.drag_stopped() { self.drag_start = None; }
                    if response.has_focus() { self.input(ui); }
                    let layout = self.session.layout();
                    for (page, rect) in layout.selection_rects(&self.session.doc, &self.session.sel.anchor, &self.session.sel.focus, self.session.page_hint) {
                        if page == self.page {
                            let min = response.rect.min + egui::vec2(rect.x, rect.y) * scale;
                            let max = min + egui::vec2(rect.w, rect.h) * scale;
                            ui.painter().rect_filled(egui::Rect::from_min_max(min, max), 0.0, egui::Color32::from_rgba_unmultiplied(35, 101, 190, 75));
                        }
                    }
                    if let Some(caret) = layout.caret_on(&self.session.sel.focus, self.session.page_hint) && caret.page == self.page {
                        let top = response.rect.min + egui::vec2(caret.x, caret.top) * scale;
                        ui.painter().line_segment([top, top + egui::vec2(0.0, caret.height * scale)], egui::Stroke::new(1.5_f32, theme::ACCENT));
                    }
                });
                });
            }
            if self.image.is_none() && !self.image_failed { ui.ctx().request_repaint(); }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_kept_in_wordcraft_and_saved_only_on_commit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("template.docx");
        office::make_text_fixture(&path, "Начальный текст")?;
        let mut editor = DocEditor::open(&path)?;
        editor.command("caret.docEnd", json!({}), true);
        editor.command("text.insert", json!({"text": " — правка", "raw": true}), true);
        assert_eq!(office::Office::discover().word_text(&path)?.trim(), "Начальный текст");
        editor.command("edit.undo", json!({}), true);
        editor.command("edit.redo", json!({}), true);
        editor.save()?;
        assert_eq!(office::Office::discover().word_text(&path)?.trim(), "Начальный текст — правка");
        Ok(())
    }
}
