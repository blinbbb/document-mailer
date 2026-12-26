//! In-app paginated DOCX editing. WordCraft maintains the document model, formatting and undo.
use crate::{editor_toolbar::Toolbar, office, theme};
use anyhow::{Context, Result};
use eframe::egui::{self};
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
    image: Option<office::WordPageTexture>,
    error: Option<String>,
    zoom: DocumentZoom,
    displayed_scale: f32,
    toolbar: Toolbar,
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
            image: None, error: None, zoom: DocumentZoom::default(), displayed_scale:1.0, toolbar: Toolbar::default(), drag_start: None, confirm_cancel: false,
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
            office::word_page_texture(ctx, "doc_editor_page", &bytes)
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
                        (L, true) => Some("para.alignLeft"), (E, true) => Some("para.alignCenter"),
                        (R, true) => Some("para.alignRight"), (J, true) => Some("para.justify"),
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
                ui.label(egui::RichText::new("Редактор DOCX").size(21.0).strong());
                ui.add(egui::Label::new(egui::RichText::new(&title).color(theme::MUTED))
                    .truncate().selectable(false)).on_hover_text(&title);
                if self.session.dirty { theme::status(ui, "Не сохранено", theme::AMBER, theme::AMBER_BG); }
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
            let state=wordcraft_engine::cmd::format::cached_state(&self.session);
            let paragraph=wordcraft_engine::cmd::para::selection_para(&self.session);
            use wordcraft_doc::props::Align;
            let align=match paragraph.align.visual(paragraph.bidi) {
                Align::Left=>0, Align::Center=>1, Align::Right=>2, Align::Justify=>3, _=>4,
            };
            let mut refocus=false;
            if let Some((id, params))=self.toolbar.show(ui,&state,align,self.session.can_undo(),self.session.can_redo()) {
                self.command(id,params,true);
                refocus=true;
            }
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
                ui.spacing_mut().item_spacing=egui::vec2(4.0,4.0);
                ui.spacing_mut().button_padding=egui::vec2(7.0,4.0);
                ui.spacing_mut().interact_size=egui::vec2(28.0,28.0);
                self.zoom.toolbar(ui,self.displayed_scale);
                let pages = self.session.layout().pages.len();
                if ui.add_enabled(self.page > 0, egui::Button::new("‹")).clicked() { self.page -= 1; self.image = None; self.image_failed = false; }
                ui.label(format!("{} / {}", self.page + 1, pages.max(1)));
                if ui.add_enabled(self.page + 1 < pages, egui::Button::new("›")).clicked() { self.page += 1; self.image = None; self.image_failed = false; }
                if !self.fields.is_empty() {
                    ui.separator();
                    ui.label("Поле из таблицы");
                    egui::ComboBox::from_id_salt("editor_merge_field").width(200.0).truncate().selected_text(&self.fields[self.field].0).show_ui(ui, |ui| {
                        for (index, (label, _, _)) in self.fields.iter().enumerate() {
                            ui.selectable_value(&mut self.field, index, label);
                        }
                    });
                    if ui.button("Вставить поле").on_hover_text("Вставить вместо выделения или в позицию курсора").clicked() {
                        let (_, tag, column) = self.fields[self.field].clone();
                        self.command("text.insert", json!({"text": tag, "raw": true}), true);
                        if self.error.is_none() { self.bindings.insert(tag, column); refocus=true; }
                    }
                }
            });
            // Keep the editing canvas tall; usage hints live on the page/toolbar tooltips.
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
                    let response = ui.put(paper, egui::Image::new(&image.handle).fit_to_exact_size(drawn).sense(egui::Sense::click_and_drag())
                        .alt_text("Редактируемая страница DOCX"));
                    let response=response.on_hover_text("Щёлкните на странице и печатайте. Выделение мышью, Ctrl+C/V/X/Z.");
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
                    if refocus { response.request_focus(); }
                    else if response.has_focus() && !ui.memory(|m|m.any_popup_open()) { self.input(ui); }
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

    fn frame(editor:&mut DocEditor,ctx:&egui::Context,size:[u32;2],cap:&mut crate::ui_snapshot::Capture,events:Vec<egui::Event>)->egui::FullOutput {
        let o=ctx.run(egui::RawInput{
            screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(size[0] as f32,size[1] as f32))),
            max_texture_side:Some(4096),events,..Default::default()
        },|ctx| { editor.show(ctx); });
        cap.update(&o.textures_delta);
        o
    }

    fn bounds(output:&egui::FullOutput,label:&str)->Result<(f64,f64,f64,f64)> {
        let rect=output.platform_output.accesskit_update.as_ref()
            .and_then(|tree|tree.nodes.iter().find(|(_,n)|n.label()==Some(label)).or_else(||tree.nodes.iter().find(|(_,n)|n.label().is_some_and(|s|s.starts_with(label)))))
            .and_then(|(_,n)|n.bounds()).with_context(||format!("Нет элемента {label}"))?;
        Ok((rect.x0,rect.y0,rect.x1,rect.y1))
    }

    fn click(editor:&mut DocEditor,ctx:&egui::Context,size:[u32;2],cap:&mut crate::ui_snapshot::Capture,label:&str)->Result<()> {
        let settled=frame(editor,ctx,size,cap,vec![]); cap.free(&settled.textures_delta);
        let o=frame(editor,ctx,size,cap,vec![]);
        let (x0,y0,x1,y1)=bounds(&o,label)?;
        cap.free(&o.textures_delta);
        let pos=egui::pos2(((x0+x1)/2.) as f32,((y0+y1)/2.) as f32);
        let hovered=frame(editor,ctx,size,cap,vec![egui::Event::PointerMoved(pos)]); cap.free(&hovered.textures_delta);
        for pressed in [true,false] {
            let o=frame(editor,ctx,size,cap,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed,modifiers:egui::Modifiers::NONE}]);
            cap.free(&o.textures_delta);
        }
        Ok(())
    }

    fn type_in_field(editor:&mut DocEditor,ctx:&egui::Context,size:[u32;2],cap:&mut crate::ui_snapshot::Capture,label:&str,value:&str,commit:bool)->Result<()> {
        click(editor,ctx,size,cap,label)?;
        let key=|key,modifiers|egui::Event::Key{key,physical_key:None,pressed:true,repeat:false,modifiers};
        let o=frame(editor,ctx,size,cap,vec![key(egui::Key::A,egui::Modifiers::COMMAND),egui::Event::Text(value.into())]); cap.free(&o.textures_delta);
        if commit {
            let o=frame(editor,ctx,size,cap,vec![key(egui::Key::Enter,egui::Modifiers::NONE)]); cap.free(&o.textures_delta);
        }
        Ok(())
    }

    #[test]
    fn word_style_ribbon_formats_the_real_docx_and_resizes() -> Result<()> {
        let dir=tempfile::tempdir()?;
        let path=dir.path().join("Демо.docx");
        office::make_text_fixture(&path,"Test formatting")?;
        let mut editor=DocEditor::open(&path)?;
        let ctx=egui::Context::default();
        ctx.enable_accesskit(); theme::install_fonts(&ctx); theme::Appearance::default().apply(&ctx);
        let mut cap=crate::ui_snapshot::Capture::default();
        let size=[1223,752];
        editor.zoom=DocumentZoom::Page;
        editor.command("select.all",json!({}),false);
        editor.command("format.font",json!({"name":"Times New Roman"}),false);
        editor.command("format.size",json!({"size":16}),false);
        let o=frame(&mut editor,&ctx,size,&mut cap,vec![]); cap.free(&o.textures_delta);
        click(&mut editor,&ctx,size,&mut cap,"Жирный")?;
        assert!(wordcraft_engine::cmd::format::state(&editor.session)["bold"].as_bool().unwrap_or(false));
        click(&mut editor,&ctx,size,&mut cap,"Курсив")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["italic"],true);
        click(&mut editor,&ctx,size,&mut cap,"Зачеркнуть")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["strike"],true);
        click(&mut editor,&ctx,size,&mut cap,"Увеличить шрифт")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["size"],18.0);
        click(&mut editor,&ctx,size,&mut cap,"По центру")?;
        assert_eq!(wordcraft_engine::cmd::para::selection_para(&editor.session).align,wordcraft_doc::props::Align::Center);
        // A direct click on the size list applies to the selected DOCX text.
        click(&mut editor,&ctx,size,&mut cap,"Выбрать размер шрифта")?;
        let snap=frame(&mut editor,&ctx,size,&mut cap,vec![]);
        if let Some(dir)=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR") {
            cap.save(&ctx,&snap,size,&PathBuf::from(dir).join("ribbon-size-menu.png"))?;
        }
        cap.free(&snap.textures_delta);
        click(&mut editor,&ctx,size,&mut cap,"14")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["size"],14.0);
        // Editable value fields commit with Enter, not by inserting a paragraph into the document.
        type_in_field(&mut editor,&ctx,size,&mut cap,"Размер шрифта","18",true)?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["size"],18.0);
        type_in_field(&mut editor,&ctx,size,&mut cap,"Шрифт","Arial",true)?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["font"],"Arial");
        // Use the installed-family picker and its search field as a user would.
        click(&mut editor,&ctx,size,&mut cap,"Выбрать шрифт из установленных")?;
        type_in_field(&mut editor,&ctx,size,&mut cap,"Найти шрифт","Times New Roman",false)?;
        let snap=frame(&mut editor,&ctx,size,&mut cap,vec![]);
        if let Some(dir)=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR") {
            cap.save(&ctx,&snap,size,&PathBuf::from(dir).join("ribbon-font-menu.png"))?;
        }
        cap.free(&snap.textures_delta);
        click(&mut editor,&ctx,size,&mut cap,"Times New Roman")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["font"],"Times New Roman");
        click(&mut editor,&ctx,size,&mut cap,"Цвет шрифта")?;
        click(&mut editor,&ctx,size,&mut cap,"Красный")?;
        assert_eq!(wordcraft_engine::cmd::format::state(&editor.session)["color"],"C00000");
        assert_eq!(editor.session.selected_text().trim(),"Test formatting");
        // Keep a selected-text screenshot showing the active controls across real window sizes.
        let snapshot=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR").map(PathBuf::from);
        for [w,h] in [[1920,1080],[1223,752],[920,650],[840,600]] {
            let size=[w,h];
            let settle=frame(&mut editor,&ctx,size,&mut cap,vec![]); cap.free(&settle.textures_delta);
            let o=frame(&mut editor,&ctx,size,&mut cap,vec![]);
            if let Some(dir)=&snapshot { cap.save(&ctx,&o,size,&dir.join(format!("ribbon-{w}x{h}.png")))?; }
            let (x0,y0,x1,y1)=bounds(&o,"Редактируемая страница DOCX")?;
            assert!(x0>=0.0 && y0>=0.0 && x1<=f64::from(w)+1. && y1<=f64::from(h)+1. && y1-y0>=250.0,
                "Страница редактора обрезана при {w}x{h}: {x0},{y0},{x1},{y1}");
            for label in ["Шрифт","Размер шрифта","Жирный","Верхний индекс","Зачеркнуть","По центру"] {
                let (x0,y0,x1,y1)=bounds(&o,label)?;
                assert!(x0>=0.0 && y0>=0.0 && x1<=f64::from(w)+1. && y1<=f64::from(h)+1. && x1>x0 && y1>y0,
                    "Панель: {label} обрезана при {w}x{h}");
            }
            cap.free(&o.textures_delta);
        }
        editor.save()?;
        let mut reopened=office::open_word(&path)?;
        office::word_command(&mut reopened,"select.all",&json!({}))?;
        let format=wordcraft_engine::cmd::format::state(&reopened);
        assert_eq!(format["bold"],true);
        assert_eq!(format["italic"],true);
        assert_eq!(format["strike"],true);
        assert_eq!(format["size"],18.0);
        assert_eq!(format["font"],"Times New Roman");
        assert_eq!(format["color"],"C00000");
        assert_eq!(reopened.selected_text().trim(),"Test formatting");
        Ok(())
    }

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
