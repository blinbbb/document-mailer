use crate::{doc_editor::{DocEditor, EditorAction, DocumentZoom}, batch::{self, Condition, Rule, Template}, mail::{self, Draft}, mail_ui, office::{self, Office, Sheet}, project, theme, vault};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Context as EguiContext, RichText};
use std::{collections::BTreeMap, path::{Path, PathBuf}, sync::mpsc};

struct Book {
    path: PathBuf,
    sheets: Vec<Sheet>,
    active: usize,
    cells: Vec<Vec<String>>,
    edits: BTreeMap<(String, usize, usize), String>,
    header: usize,
    row: usize,
}

impl Book {
    fn open(office: &Office, path: PathBuf) -> Result<Self> {
        let sheets = office.sheets(&path)?;
        let first = sheets.first().context("В книге нет листов")?;
        let cells = office.cells(&path, first, true)?;
        Ok(Self { path, sheets, active: 0, cells, edits: BTreeMap::new(), header: 0, row: 1 })
    }

    fn select_sheet(&mut self, office: &Office, index: usize) -> Result<()> {
        let sheet = &self.sheets[index];
        let mut cells = office.cells(&self.path, sheet, true)?;
        for ((name, row, column), value) in &self.edits {
            if name == &sheet.name {
                if cells.len() <= *row { cells.resize_with(row + 1, Vec::new); }
                if cells[*row].len() <= *column { cells[*row].resize(column + 1, String::new()); }
                cells[*row][*column].clone_from(value);
            }
        }
        self.active = index;
        self.cells = cells;
        self.header = 0;
        self.row = 1;
        Ok(())
    }

    fn headers(&self) -> Vec<String> {
        let columns = self.cells.iter().map(Vec::len).max().unwrap_or(0);
        let header = self.cells.get(self.header).map(Vec::as_slice).unwrap_or_default();
        (0..columns).map(|column| {
            let address = office::address(self.header, column);
            let title = batch::cell(header, column).trim();
            if title.is_empty() { address } else { format!("{title} ({address})") }
        }).collect()
    }

    fn values(&self, office: &Office) -> Result<Vec<Vec<String>>> {
        let sheet = &self.sheets[self.active];
        if self.edits.is_empty() {
            return office.cells(&self.path, sheet, false);
        }
        let dir = tempfile::tempdir()?;
        let updated = dir.path().join("updated.xlsx");
        office.save_book(&self.path, &updated, &self.edits)?;
        let updated_sheet = office.sheets(&updated)?.into_iter().find(|item| item.name == sheet.name)
            .context("Лист отсутствует в сохранённой копии XLSX")?;
        office.cells(&updated, &updated_sheet, false)
    }
}

struct Doc {
    template: Template,
    title: String,
    pages: usize,
    page: usize,
    revision: usize,
    zoom: DocumentZoom,
    displayed_scale: f32,
    marking_zone: bool,
    image: Option<office::WordPageTexture>,
    point: Option<egui::Vec2>,
    drag: Option<(egui::Vec2, egui::Vec2)>,
    selection: Option<(office::WordSelection, office::WordPageTexture)>,
    editor_draft: Option<PathBuf>,
    editor_fields: BTreeMap<String, usize>,
}

impl Doc {
    fn open(office: &Office, ctx: &EguiContext, path: PathBuf) -> Result<Self> {
        let fields = office::tags(&office.word_text(&path)?).into_iter().map(|tag| (tag, None)).collect();
        let pages = office.pages(&path)?;
        let image = Some(page_texture(office, ctx, &path, 0)?);
        let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Self { title, template: Template { document: path, fields, protected: Vec::new() }, pages, page: 0,
            revision: 0, zoom:DocumentZoom::default(), displayed_scale:1.0, marking_zone:false, image, point: None, drag: None, selection: None,
            editor_draft: None, editor_fields: BTreeMap::new() })
    }

    fn open_template(office: &Office, ctx: &EguiContext, original: &Path, workdir: &Path) -> Result<Self> {
        let directory = tempfile::tempdir_in(workdir)?;
        let name = original.file_name().context("У шаблона нет имени файла")?;
        let copy = directory.path().join(name);
        std::fs::copy(original, &copy)?;
        let doc = Self::open(office, ctx, copy)?;
        let _ = directory.keep();
        Ok(doc)
    }

    fn turn(&mut self, office: &Office, ctx: &EguiContext, page: usize) -> Result<()> {
        self.image = Some(page_texture(office, ctx, &self.template.document, page)?);
        self.page = page;
        self.clear_selection();
        Ok(())
    }

    fn clear_selection(&mut self) {
        self.point = None;
        self.drag = None;
        self.selection = None;
    }

    fn open_editor(&mut self, workdir: &Path) -> Result<()> {
        if self.editor_draft.is_none() {
            let folder = tempfile::tempdir_in(workdir)?;
            let draft = folder.path().join(&self.title);
            std::fs::copy(&self.template.document, &draft)?;
            let _ = folder.keep();
            self.editor_draft = Some(draft);
        }
        office::open_docx(self.editor_draft.as_deref().context("Нет копии шаблона")?)
    }

    fn apply_editor(&mut self, office: &Office, ctx: &EguiContext, workdir: &Path) -> Result<()> {
        let draft = self.editor_draft.as_ref().context("Сначала откройте копию шаблона для правки")?;
        let mut updated = Self::open_template(office, ctx, draft, workdir)?;
        for (tag, column) in &mut updated.template.fields {
            *column = self.editor_fields.get(tag).copied()
                .or_else(|| self.template.fields.get(tag).copied().flatten());
        }
        updated.revision = self.revision;
        updated.template.protected.clone_from(&self.template.protected);
        *self = updated;
        Ok(())
    }

    fn shrink_selection(&mut self, office: &Office, ctx: &EguiContext, workdir: &Path, slot: usize) -> Result<()> {
        let (selection, _) = self.selection.as_ref().context("Выделите текст на странице")?;
        let size = selection.size.context("WordCraft не определил размер шрифта")?;
        ensure!(size > 6.0, "Размер шрифта уже достиг 6 пт");
        let commands = vec![selection.command(), serde_json::json!({
            "command": "format.size", "params": {"size": (size - 1.0).max(6.0)}
        })];
        self.change(office, ctx, workdir, slot, commands, "")
    }

    fn select(&mut self, office: &Office, ctx: &EguiContext, start: egui::Vec2, end: egui::Vec2) -> Result<()> {
        self.clear_selection();
        let (range, image) = office.select_on_page(&self.template.document, self.page,
            (start.x, start.y), (end.x, end.y))?;
        self.selection = Some((range, texture(ctx, &image)?));
        Ok(())
    }

    fn insert_commands(&self, text: &str) -> Option<Vec<serde_json::Value>> {
        if let Some((selection, _)) = &self.selection {
            Some(selection.replace_with(text))
        } else {
            self.point.map(|point| vec![office::place_caret(self.page, point.x, point.y), office::insert_text(text)])
        }
    }

    fn change(&mut self, office: &Office, ctx: &EguiContext, workspace: &Path,
        slot: usize, commands: Vec<serde_json::Value>, required_tag: &str) -> Result<()> {
        let next = workspace.join(format!("template-{slot}-{}.docx", self.revision + 1));
        office.patch_doc(&self.template.document, &[&next], commands)?;
        let tags = office::tags(&office.word_text(&next)?);
        ensure!(required_tag.is_empty() || tags.contains(required_tag), "Поле не вставлено. Проверьте позицию или текст.");
        let fields = tags.into_iter()
            .map(|tag| {
                let column = self.template.fields.get(&tag).copied().flatten();
                (tag, column)
            }).collect();
        let pages = office.pages(&next)?;
        let page = self.page.min(pages.saturating_sub(1));
        let image = page_texture(office, ctx, &next, page)?;
        self.template = Template { document: next, fields, protected: self.template.protected.clone() };
        self.revision += 1;
        self.pages = pages;
        self.page = page;
        self.image = Some(image);
        self.clear_selection();
        Ok(())
    }
}

fn page_texture(office: &Office, ctx: &EguiContext, path: &Path, page: usize) -> Result<office::WordPageTexture> {
    texture(ctx, &office.render(path, page)?)
}

fn texture(ctx: &EguiContext, data: &[u8]) -> Result<office::WordPageTexture> {
    office::word_page_texture(ctx, "Страница DOCX", data)
}

#[derive(Clone, Copy, PartialEq)]
enum Tab { Data, Templates, Output, Review, Mail, Profile }

impl Tab {
    const ALL: [Self; 6] = [Self::Data, Self::Templates, Self::Output, Self::Review, Self::Mail, Self::Profile];

    fn label(self) -> &'static str {
        match self {
            Self::Profile => "Профиль",
            Self::Data => "Таблица",
            Self::Templates => "Шаблоны",
            Self::Output => "Документы",
            Self::Review => "Проверка",
            Self::Mail => "Отправка",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GenerationMode { Preview, DocumentsOnly, PrepareMail }

struct Generated {
    folder: PathBuf,
    preview: Option<(PathBuf, PathBuf)>,
    run: Option<String>,
    count: usize,
    warnings: Vec<LayoutWarning>,
}

struct LayoutWarning {
    row: usize,
    pdf: PathBuf,
    note: String,
}

pub struct Mailer {
    office: Office,
    workspace: tempfile::TempDir,
    tab: Tab,
    book: Option<Book>,
    docs: [Option<Doc>; 2],
    active_doc: usize,
    template_editor: Option<(usize, DocEditor)>,
    template_controls_open: bool,
    column: Option<usize>,
    old_text: String,
    document_text: String,
    find: String,
    replace: String,
    data_query: String,
    rule_column: Option<usize>,
    condition: Condition,
    expected: String,
    filename_column: Option<usize>,
    output_mail: bool,
    output_all: bool,
    status: String,
    error: bool,
    job: Option<mpsc::Receiver<Result<Generated>>>,
    last_output: Option<PathBuf>,
    preview: Option<(Doc, PathBuf)>,
    preview_pdf: crate::pdf_preview::PdfPreview,
    project_path: Option<PathBuf>,
    draft: Draft,
    mail: mail_ui::Screen,
    appearance: theme::Appearance,
    warnings: Vec<LayoutWarning>,
}

impl Mailer {
    pub fn new(ctx: &EguiContext) -> Result<Self> {
        Self::with_mail(ctx, mail_ui::Screen::new()?)
    }

    fn with_mail(ctx: &EguiContext, mail: mail_ui::Screen) -> Result<Self> {
        theme::install_fonts(ctx);
        let appearance: theme::Appearance = std::fs::read(mail.delivery.root.join("display.json"))
            .ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        appearance.apply(ctx);
        Ok(Self {
            office: Office::discover(), workspace: tempfile::tempdir()?, tab: Tab::Data, book: None,
            docs: [None, None], active_doc: 0, template_editor: None, template_controls_open: false, column: None, old_text: String::new(),
            document_text: String::new(),
            find: String::new(), replace: String::new(), data_query: String::new(), rule_column: None, condition: Condition::Filled,
            expected: String::new(), filename_column: None, output_mail: true, output_all: true, status: String::new(), error: false,
            job: None, last_output: None, preview: None, preview_pdf: Default::default(), project_path: None,
            draft: Draft { delay: 12, delay_max: Some(22), ..Default::default() }, mail, appearance,
            warnings: Vec::new(),
        })
    }

    fn report(&mut self, result: Result<()>, success: &str) {
        self.error = result.is_err();
        self.status = match result {
            Ok(()) => success.to_owned(),
            Err(error) => format!("{error:#}"),
        };
    }

    fn reset_columns(&mut self) {
        self.column = None;
        self.rule_column = None;
        self.filename_column = None;
        for doc in self.docs.iter_mut().flatten() {
            for binding in doc.template.fields.values_mut() {
                *binding = None;
            }
        }
        self.draft.recipients.clear();
        self.draft.fields.clear();
    }

    fn import_book(&mut self, path: PathBuf) -> Result<()> {
        let mut book = Book::open(&self.office, path)?;
        if let Some(previous) = &self.book {
            let old = &previous.sheets[previous.active].name;
            if let Some(sheet) = book.sheets.iter().position(|sheet| &sheet.name == old) {
                book.select_sheet(&self.office, sheet)?;
            }
            book.header = previous.header.min(book.cells.len().saturating_sub(1));
            book.row = book.header + 1;
            let from = previous.cells.get(previous.header).map(Vec::as_slice).unwrap_or_default();
            let to = book.cells.get(book.header).map(Vec::as_slice).unwrap_or_default();
            let remap = |index: usize| {
                let name = from.get(index)?.trim();
                if name.is_empty() || from.iter().filter(|value| value.trim() == name).count() != 1 {
                    return None;
                }
                let mut matches = to.iter().enumerate().filter(|(_, value)| value.trim() == name);
                let (index, _) = matches.next()?;
                matches.next().is_none().then_some(index)
            };
            for doc in self.docs.iter_mut().flatten() {
                for column in doc.template.fields.values_mut() { *column = column.and_then(remap); }
            }
            self.rule_column = self.rule_column.and_then(remap);
            self.filename_column = self.filename_column.and_then(remap);
            self.draft.recipients = self.draft.recipients.iter().copied().filter_map(remap).collect();
            self.draft.fields.retain(|_, column| {
                if let Some(next) = remap(*column) {
                    *column = next;
                    true
                } else { false }
            });
        }
        self.column = None;
        self.preview = None;
        self.book = Some(book);
        self.data_query.clear();
        Ok(())
    }

    fn save_project(&mut self, file: PathBuf) -> Result<()> {
        let book = self.book.as_ref().context("Откройте XLSX перед сохранением проекта")?;
        let temporary = tempfile::tempdir_in(self.workspace.path())?;
        let edited = temporary.path().join("table.xlsx");
        let source = if book.edits.is_empty() { &book.path } else {
            self.office.save_book(&book.path, &edited, &book.edits)?;
            &edited
        };
        let settings = project::Settings {
            version: 1, sheet: book.sheets[book.active].name.clone(), header: book.header,
            fields: std::array::from_fn(|i| self.docs[i].as_ref().map(|doc| doc.template.fields.clone())),
            protected: std::array::from_fn(|i| self.docs[i].as_ref().map(|doc| doc.template.protected.clone()).unwrap_or_default()),
            rule_column: self.rule_column, condition: self.condition, expected: self.expected.clone(),
            filename_column: self.filename_column, mail: self.draft.clone(),
        };
        project::save(&file, &settings, source, std::array::from_fn(|i| {
            self.docs[i].as_ref().map(|doc| doc.template.document.as_path())
        }))?;
        self.project_path = Some(file);
        Ok(())
    }

    fn open_project(&mut self, ctx: &EguiContext, file: PathBuf) -> Result<()> {
        let work = tempfile::tempdir_in(self.workspace.path())?;
        let opened = project::open(&file, work.path())?;
        let mut book = Book::open(&self.office, opened.book)?;
        let sheet = book.sheets.iter().position(|sheet| sheet.name == opened.settings.sheet)
            .context("Лист проекта отсутствует")?;
        book.select_sheet(&self.office, sheet)?;
        book.header = opened.settings.header.min(book.cells.len().saturating_sub(1));
        book.row = book.header + 1;
        let column_count = book.headers().len();
        let mut docs = [None, None];
        for (index, path) in opened.documents.into_iter().enumerate() {
            if let Some(path) = path {
                let mut doc = Doc::open(&self.office, ctx, path)?;
                if let Some(bindings) = &opened.settings.fields[index] {
                    for (tag, column) in &mut doc.template.fields {
                        *column = bindings.get(tag).copied().flatten().filter(|value| *value < column_count);
                    }
                }
                doc.template.protected = opened.settings.protected[index].iter().copied().filter(|z| z.valid() && z.page < doc.pages).collect();
                docs[index] = Some(doc);
            }
        }
        let _ = work.keep();
        self.book = Some(book);
        self.data_query.clear();
        self.docs = docs;
        self.active_doc = 0;
        self.column = None;
        self.preview = None;
        self.rule_column = opened.settings.rule_column.filter(|index| *index < column_count);
        self.condition = opened.settings.condition;
        self.expected = opened.settings.expected;
        self.filename_column = opened.settings.filename_column.filter(|index| *index < column_count);
        self.draft = opened.settings.mail;
        self.draft.recipients.retain(|index| *index < column_count);
        self.draft.fields.retain(|_, index| *index < column_count);
        self.project_path = Some(file);
        self.tab = Tab::Data;
        Ok(())
    }

    fn choose_book(&mut self) {
        if let Some(path) = rfd::FileDialog::new().add_filter("Excel", &["xlsx"]).pick_file() {
            let result = self.import_book(path);
            if result.is_ok() { self.tab = Tab::Data; }
            self.report(result, "Книга открыта. Проверьте столбцы и привязки полей.");
        }
    }

    fn choose_project(&mut self, ctx: &EguiContext) {
        if let Some(file) = rfd::FileDialog::new().add_filter("Проект", &["mailer"]).pick_file() {
            let result = self.open_project(ctx, file);
            self.report(result, "Проект открыт");
        }
    }

    fn profile(&mut self, ui: &mut egui::Ui) {
        theme::page(ui, "Почтовый профиль", "Войдите в сохранённый профиль или настройте почту для отправки.");
        if self.mail.profile_confirmed(&self.draft) {
            theme::card(ui, |ui| {
                ui.strong(&self.draft.profile_label);
                if theme::primary(ui, true, "Далее · Таблица получателей").clicked() { self.tab = Tab::Data; }
            });
        }
        if !self.mail.profile_confirmed(&self.draft) && ui.button("Продолжить без почты · Таблица").clicked() {
            self.tab = Tab::Data;
        }
        if let Some(result) = self.mail.profile_ui(ui, &mut self.draft) { self.report_message(result); }
    }

    fn data(&mut self, ui: &mut egui::Ui) {
        let detail = self.book.as_ref().and_then(|book| book.path.file_name())
            .map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Данные для документов и писем".into());
        theme::page(ui, "1. Таблица получателей", detail);
        if self.book.is_none() {
            theme::empty(ui, "Начните с таблицы или готового проекта",
                "Выберите Excel с данными, затем настройте шаблон и сформируйте документы.", |ui| {
                ui.horizontal_wrapped(|ui| {
                    if theme::primary(ui, true, "Открыть XLSX…").clicked() { self.choose_book(); }
                    if ui.button("Открыть проект .mailer…").clicked() { self.choose_project(ui.ctx()); }
                });
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Открыть другой XLSX…").clicked() { self.choose_book(); }
            if theme::primary(ui, true, "Далее · Шаблоны").clicked() { self.tab = Tab::Templates; }
        });
        let Some(book) = &mut self.book else {
            return;
        };
        let mut next = book.active;
        let previous_header = book.header;
        let mut action = Ok(());
        let mut notice = None;
        theme::card(ui, |ui| ui.horizontal_wrapped(|ui| {
            let sheet_label = ui.label("Лист");
            egui::ComboBox::from_id_salt("sheet").selected_text(&book.sheets[book.active].name)
                .show_ui(ui, |ui| {
                    for (index, sheet) in book.sheets.iter().enumerate() {
                        ui.selectable_value(&mut next, index, &sheet.name);
                    }
                }).response.labelled_by(sheet_label.id);
            let heading_label = ui.label("Строка заголовков");
            let mut display_header = book.header + 1;
            ui.add(egui::DragValue::new(&mut display_header).range(1..=book.cells.len().max(1))).labelled_by(heading_label.id);
            book.header = display_header - 1;
            if ui.button("Сохранить копию XLSX…").clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Excel", &["xlsx"])
                    .set_file_name("Таблица.xlsx").save_file() {
                action = if same_path(&path, &book.path) {
                    Err(anyhow::anyhow!("Выберите другое имя для копии"))
                } else {
                    self.office.save_book(&book.path, &path, &book.edits)
                };
                notice = Some("Копия XLSX сохранена");
            }
            if ui.button("Добавить строку").clicked() && book.cells.len() < 1_048_576 {
                let columns = book.headers().len().max(1);
                book.cells.push(vec![String::new(); columns]);
                book.row = book.cells.len() - 1;
            }
            if ui.button("Добавить столбец").clicked() && book.cells.len() > book.header {
                let column = book.headers().len();
                if column < 16_384 {
                    for row in &mut book.cells { row.resize(column + 1, String::new()); }
                    let name = format!("Столбец {}", column + 1);
                    book.cells[book.header][column] = name.clone();
                    book.edits.insert((book.sheets[book.active].name.clone(), book.header, column), name);
                }
            }
        }));
        if next != book.active {
            let result = book.select_sheet(&self.office, next);
            if result.is_ok() { self.data_query.clear(); self.reset_columns(); }
            self.report(result, "");
            return;
        }
        if previous_header != book.header {
            if book.row <= book.header { book.row = book.header + 1; }
            self.reset_columns();
            return;
        }
        let headers = book.headers();
        egui::CollapsingHeader::new("Названия столбцов").show(ui, |ui| {
            if let Some(row) = book.cells.get_mut(book.header) {
                ui.horizontal_wrapped(|ui| {
                    for column in 0..headers.len() {
                        if row.len() <= column { row.resize(column + 1, String::new()); }
                        let address = office::address(book.header, column);
                        let label = ui.label(&address);
                        if ui.add(egui::TextEdit::singleline(&mut row[column]).id_salt(("heading", column))
                            .desired_width(140.0)).labelled_by(label.id).changed() {
                            book.edits.insert((book.sheets[book.active].name.clone(), book.header, column), row[column].clone());
                        }
                    }
                });
            }
        });
        egui::CollapsingHeader::new("Массовая замена в столбце").show(ui, |ui| ui.horizontal_wrapped(|ui| {
            ui.strong("Замена");
            column_selector(ui, "replace_column", &mut self.column, &headers);
            ui.add(egui::TextEdit::singleline(&mut self.find).hint_text("Найти").desired_width(140.0));
            ui.add(egui::TextEdit::singleline(&mut self.replace).hint_text("Заменить на").desired_width(140.0));
            if ui.add_enabled(self.column.is_some() && !self.find.is_empty(), egui::Button::new("Заменить в столбце")).clicked()
                && let Some(column) = self.column {
                for (index, cells) in book.cells.iter_mut().enumerate().skip(book.header + 1) {
                    if let Some(value) = cells.get_mut(column)
                        && !value.starts_with('=') && value.contains(&self.find) {
                        *value = value.replace(&self.find, &self.replace);
                        book.edits.insert((book.sheets[book.active].name.clone(), index, column), value.clone());
                    }
                }
            }
        }));
        let first = (book.header + 1).min(book.cells.len());
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.data_query).hint_text("Найти запись в таблице").desired_width(270.0));
            ui.label(egui::RichText::new(format!("{} строк · {} столбцов", book.cells.len() - first, headers.len())).color(theme::MUTED));
            if !self.data_query.is_empty() && ui.button("Сбросить поиск").clicked() { self.data_query.clear(); }
        });
        let query = self.data_query.trim().to_lowercase();
        let filtered: Option<Vec<usize>> = (!query.is_empty()).then(|| book.cells.iter().enumerate().skip(first)
            .filter(|(index, cells)| (index + 1).to_string() == query || cells.iter().any(|cell| cell.to_lowercase().contains(&query)))
            .map(|(index, _)| index).collect());
        if let Some(rows) = &filtered { ui.label(egui::RichText::new(format!("Найдено {} записей. Поиск меняет только отображение, не объём пакетной обработки.", rows.len())).small().color(theme::MUTED)); }
        let show_row = ui.horizontal_wrapped(|ui| {
            let label = ui.label("Строка предпросмотра");
            let mut input = book.row + 1;
            let first = book.header + 2;
            let last = book.cells.len();
            if first <= last && ui.add(egui::DragValue::new(&mut input).range(first..=last))
                .labelled_by(label.id).changed() {
                book.row = input - 1;
                true
            } else {
                false
            }
        }).inner;
        let name = &book.sheets[book.active].name;
        let height = ui.available_height().min(ui.ctx().screen_rect().height() - 130.0).max(170.0);
        let mut scroll = egui::ScrollArea::both().auto_shrink([false, false]).max_height(height);
        if show_row {
            let index = filtered.as_ref().and_then(|rows| rows.iter().position(|row| *row == book.row)).unwrap_or_else(|| book.row.saturating_sub(first));
            scroll = scroll.vertical_scroll_offset(index as f32 * (34.0 + ui.spacing().item_spacing.y));
        }
        let shown_count = filtered.as_ref().map(Vec::len).unwrap_or(book.cells.len() - first);
        // Fill desktop widths when there are few columns, retain horizontal scrolling on dense sheets.
        let column_width = ((ui.available_width() - 115.0) / headers.len().max(1) as f32 - 20.0).clamp(170.0, 480.0);
        theme::card(ui, |ui| scroll.show_rows(ui, 34.0, shown_count, |ui, range| {
            egui::Grid::new("cells").striped(true).min_col_width(60.0).min_row_height(34.0).show(ui, |ui| {
                ui.strong("Строка");
                let mut column_labels = Vec::with_capacity(headers.len());
                for column in 0..headers.len() {
                    let address = office::address(0, column);
                    let label = ui.add_sized([column_width, 30.0], egui::Label::new(RichText::new(&headers[column]).strong()).truncate())
                        .on_hover_text(format!("{} · {}", address.trim_end_matches('1'), &headers[column]));
                    column_labels.push(label.id);
                }
                ui.end_row();
                for index in range.map(|index| filtered.as_ref().map(|rows| rows[index]).unwrap_or(first + index)) {
                    let row = ui.add_enabled_ui(index > book.header, |ui| {
                        let response = ui.selectable_value(&mut book.row, index, (index + 1).to_string())
                            .on_hover_text(format!("Данные из строки {}", index + 1));
                        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel,
                            ui.is_enabled(), book.row == index, format!("Строка {}", index + 1)));
                        response.id
                    }).inner;
                    // CSV rows can be shorter than the common column count. Keep empty cells editable.
                    book.cells[index].resize(headers.len(), String::new());
                    for (column, value) in book.cells[index].iter_mut().enumerate() {
                        let address = office::address(index, column);
                        let response = ui.add(egui::TextEdit::singleline(value).id_salt((index, column))
                            .desired_width(column_width)).labelled_by(column_labels[column]).labelled_by(row);
                        if response.on_hover_text(&address).changed() {
                            book.edits.insert((name.clone(), index, column), value.clone());
                        }
                    }
                    ui.end_row();
                }
            });
        }));
        if let Some(notice) = notice {
            self.report(action, notice);
        }
    }

    fn templates(&mut self, ui: &mut egui::Ui) {
        let compact_header=ui.ctx().screen_rect().height()<820.0 || ui.available_width()<1000.0;
        if compact_header {
            ui.spacing_mut().interact_size.y=26.0;
            ui.spacing_mut().button_padding=egui::vec2(7.0,4.0);
            ui.spacing_mut().item_spacing=egui::vec2(6.0,5.0);
        }
        ui.label(RichText::new("2. Шаблоны документов").size(if compact_header {19.0} else {23.0}).strong());
        let mut result = None;
        let mut selection_result = None;
        template_bar(ui, compact_header, |ui| ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
            if theme::tab(ui, self.active_doc == 0, "Основной").clicked() { self.active_doc = 0; }
            if theme::tab(ui, self.active_doc == 1, "По условию").clicked() { self.active_doc = 1; }
            if theme::primary(ui, true, "Открыть DOCX…").clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Word", &["docx"]).pick_file() {
                match Doc::open_template(&self.office, ui.ctx(), &path, self.workspace.path()) {
                    Ok(doc) => self.docs[self.active_doc] = Some(doc),
                    Err(error) => result = Some(Err(error)),
                }
            }
            if ui.add_enabled(self.docs[0].is_some(), egui::Button::new("Далее · Документы")).clicked() {
                self.tab = Tab::Output;
            }
        }));
        let Some(doc) = &mut self.docs[self.active_doc] else {
            if let Some(result) = result { self.report(result, ""); }
            theme::empty(ui, "Шаблон не выбран", "Откройте DOCX. Его метки появятся в списке полей.", |_| ());
            return;
        };
        let headers = self.book.as_ref().map(Book::headers).unwrap_or_default();
        template_bar(ui, compact_header, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
                ui.add(egui::Label::new(RichText::new(&doc.title).strong()).truncate()).on_hover_text(&doc.title);
                if theme::primary(ui, true, "Редактировать DOCX здесь").clicked() {
                    match DocEditor::open(&doc.template.document) {
                        Ok(mut editor) => {
                            let mut used: std::collections::BTreeSet<String> = doc.template.fields.keys().chain(doc.editor_fields.keys()).cloned().collect();
                            let fields = headers.iter().enumerate().map(|(column, header)| {
                                let mut tag = available_tag(doc, column, header);
                                while !used.insert(tag.clone()) {
                                    tag = format!("{{{{{} · столбец {}}}}}", tag.trim_matches(['{', '}']), column + 1);
                                }
                                (header.clone(), tag, column)
                            }).collect();
                            editor.set_fields(fields);
                            self.template_editor = Some((self.active_doc, editor));
                        },
                        Err(error) => result = Some(Err(error)),
                    }
                }
                if ui.button("Внешний редактор…").clicked() {
                    result = Some(doc.open_editor(self.workspace.path()));
                }
                if ui.add_enabled(doc.editor_draft.is_some(), egui::Button::new("Загрузить сохранённые правки")).clicked() {
                    result = Some(doc.apply_editor(&self.office, ui.ctx(), self.workspace.path()));
                }
            });
            if doc.editor_draft.is_some() {
                ui.label("В редакторе выделите текст, вставьте скопированное поле и сохраните DOCX.");
            }
        });
        // Reserve both panes from the actual window before drawing any content. A long
        // column name must not expand the inspector and push the paper past the viewport.
        let split = ui.available_width() >= 720.0 && ui.ctx().screen_rect().height() >= 700.0 && ui.available_height() >= 270.0;
        let mut show_controls = self.template_controls_open;
        if !split {
            ui.horizontal_wrapped(|ui| {
                if theme::tab(ui, !show_controls, "Документ").clicked() { show_controls = false; }
                if theme::tab(ui, show_controls, "Поля и контроль вёрстки").clicked() { show_controls = true; }
                if doc.marking_zone { ui.colored_label(theme::AMBER, "Выделите область мышью"); }
            });
        }
        let (work, _) = ui.allocate_exact_size(ui.available_size().max(egui::vec2(1.0, 1.0)), egui::Sense::hover());
        let sidebar_w = (work.width()*0.30).clamp(235.0, 310.0);
        let control_rect = if split { egui::Rect::from_min_size(work.min, egui::vec2(sidebar_w, work.height())) } else { work };
        let preview_rect = if split { egui::Rect::from_min_max(egui::pos2(control_rect.right()+8.0,work.top()), work.max) } else { work };
        let switched_to_preview = std::cell::Cell::new(false);
        let mut draw_controls = |controls: &mut egui::Ui| {
            controls.strong("Контроль вёрстки");
            if theme::tab(controls,doc.marking_zone,"Отметить защищённую область").on_hover_text("Выделите прямоугольник вокруг печати или линии. Текст не должен входить в эту область.").clicked() {
                doc.marking_zone = !doc.marking_zone;
                doc.clear_selection();
                if doc.marking_zone { switched_to_preview.set(true); }
            }
            if doc.marking_zone { controls.colored_label(theme::AMBER,"Протяните рамку на странице. Esc — выход."); }
            if !doc.template.protected.is_empty() {
                controls.label(format!("Областей: {}",doc.template.protected.len()));
                if controls.button("Удалить области этой страницы").clicked() {
                    doc.template.protected.retain(|z|z.page!=doc.page);
                }
            } else { controls.label(RichText::new("Автопроверка рисунков и линий. При необходимости отметьте точную область.").small().color(theme::MUTED)); }
            controls.separator();
            controls.strong("Поля документа");
            if headers.is_empty() {
                controls.label("Откройте XLSX, чтобы связать поля со столбцами.");
            } else if doc.template.fields.is_empty() {
                controls.label("Выделите текст на странице или щёлкните в месте вставки.");
            }
            for (tag, selected) in &mut doc.template.fields {
                controls.label(RichText::new(tag).small()).on_hover_text(tag);
                bounded_column_selector(controls, ("binding", tag), selected, &headers);
                controls.add_space(3.0);
            }
            controls.separator();
            if let Some((selection, _)) = &doc.selection {
                controls.strong("Выделенный текст");
                egui::ScrollArea::vertical().id_salt("selection_text").max_height(90.0).show(controls, |ui| {
                    ui.label(&selection.text);
                });
                if controls.button("Снять выделение").clicked() { doc.clear_selection(); }
            }
            bounded_column_selector(controls, "insert_column", &mut self.column, &headers);
            if controls.add_enabled(self.column.is_some(),
                egui::Button::new("Скопировать поле")).clicked() && let Some(column) = self.column {
                let tag = available_tag(doc, column, &headers[column]);
                controls.ctx().copy_text(tag.clone());
                doc.editor_fields.insert(tag, column);
            }
            let positioned = doc.point.is_some() || doc.selection.is_some();
            let field_action = if doc.selection.is_some() { "Заменить выделение полем" } else { "Вставить поле на странице" };
            if theme::primary(controls, positioned && self.column.is_some(), field_action).clicked()
                && let Some(column) = self.column {
                let tag = available_tag(doc, column, &headers[column]);
                if let Some(commands) = doc.insert_commands(&tag) {
                    result = Some(apply_field(doc, &self.office, controls.ctx(), self.workspace.path(),
                        self.active_doc, commands, tag, column));
                }
            }
            egui::CollapsingHeader::new("Поиск, замена и другие действия").show(controls, |controls| {
            let old = controls.label("Найти в шаблоне");
            controls.add(egui::TextEdit::singleline(&mut self.old_text).hint_text("Точный текст")).labelled_by(old.id);
            if controls.add_enabled(!self.old_text.is_empty() && self.column.is_some(), egui::Button::new("Заменить все вхождения полем")).clicked()
                && let Some(column) = self.column {
                let tag = available_tag(doc, column, &headers[column]);
                let commands = vec![office::replacement(&self.old_text, &tag)];
                result = Some(apply_field(doc, &self.office, controls.ctx(), self.workspace.path(),
                    self.active_doc, commands, tag, column));
            }
            controls.separator();
            let new = controls.label("Новый текст");
            controls.add(egui::TextEdit::singleline(&mut self.document_text)).labelled_by(new.id);
            let text_action = if doc.selection.is_some() { "Заменить выделение текстом" } else { "Вставить текст на странице" };
            if controls.add_enabled(positioned && !self.document_text.is_empty(),
                egui::Button::new(text_action)).clicked() && let Some(commands) = doc.insert_commands(&self.document_text) {
                result = Some(doc.change(&self.office, controls.ctx(), self.workspace.path(),
                    self.active_doc, commands, ""));
            }
            if controls.add_enabled(!self.old_text.is_empty(), egui::Button::new("Заменить найденный текст")).clicked() {
                let commands = vec![office::replacement(&self.old_text, &self.document_text)];
                result = Some(doc.change(&self.office, controls.ctx(), self.workspace.path(),
                    self.active_doc, commands, ""));
            }
            if doc.selection.is_some() && controls.button("Уменьшить шрифт выделения на 1 пт").clicked() {
                result = Some(doc.shrink_selection(&self.office, controls.ctx(), self.workspace.path(), self.active_doc));
            }
            if controls.button("Сохранить копию шаблона…").clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Word", &["docx"])
                    .set_file_name("Шаблон.docx").save_file() {
                result = Some(if same_path(&path, &doc.template.document) {
                    Err(anyhow::anyhow!("Выберите другое имя для копии шаблона"))
                } else {
                    std::fs::copy(&doc.template.document, path).map(|_| ()).map_err(Into::into)
                });
            }
            });
        };
        if split || show_controls {
            ui.painter().rect_filled(control_rect, 0.0, theme::SURFACE);
            ui.painter().rect_stroke(control_rect, 0.0, egui::Stroke::new(1.0,theme::LINE), egui::StrokeKind::Inside);
            let mut controls=ui.new_child(egui::UiBuilder::new().id_salt("template_fields_panel")
                .max_rect(control_rect.shrink(12.0)).layout(egui::Layout::top_down(egui::Align::Min)));
            controls.set_clip_rect(control_rect.intersect(ui.clip_rect()));
            controls.style_mut().wrap_mode=Some(egui::TextWrapMode::Wrap);
            egui::ScrollArea::vertical().id_salt("template_controls_scroll").auto_shrink([false, false])
                .show(&mut controls, |ui| { ui.set_max_width((control_rect.width()-36.0).max(1.0)); draw_controls(ui); });
        }
        if switched_to_preview.get() { self.template_controls_open=false; ui.ctx().request_repaint(); }
        else { self.template_controls_open=show_controls; }
        let mut draw_preview = |preview: &mut egui::Ui| {
            preview.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
                if ui.add_enabled(doc.page > 0, egui::Button::new("‹")).on_hover_text("Предыдущая страница").clicked() {
                    result = Some(doc.turn(&self.office, ui.ctx(), doc.page - 1));
                }
                ui.label(format!("{} / {}", doc.page + 1, doc.pages));
                if ui.add_enabled(doc.page + 1 < doc.pages, egui::Button::new("›")).on_hover_text("Следующая страница").clicked() {
                    result = Some(doc.turn(&self.office, ui.ctx(), doc.page + 1));
                }
                ui.separator();
                doc.zoom.toolbar(ui,doc.displayed_scale);
            });
            if preview.input(|i|i.key_pressed(egui::Key::Escape)) { doc.marking_zone=false; doc.drag=None; }
            let viewport = preview.available_size().max(egui::vec2(1.0,1.0));
            let height = viewport.y;
            egui::ScrollArea::both().id_salt("document").auto_shrink([false, false]).max_height(height).max_width(viewport.x).show(preview, |ui| {
                if let Some(image) = doc.selection.as_ref().map(|(_, highlight)| highlight).or(doc.image.as_ref()) {
                    let original = image.size_vec2()/office::WORD_RENDER_SCALE;
                    let scale = doc.zoom.scale(original,egui::vec2(viewport.x,height));
                    doc.displayed_scale=scale;
                    let drawn = original * scale;
                    let (surface, _) = ui.allocate_exact_size((egui::vec2(viewport.x, height)-egui::vec2(14.0,14.0)).max(drawn + egui::vec2(24.0,24.0)), egui::Sense::hover());
                    let page = egui::Rect::from_center_size(surface.center(), drawn);
                    ui.painter().rect_filled(page.translate(egui::vec2(0.0, 3.0)), 1, theme::LINE);
                    let response = ui.put(page, egui::Image::new(&image.handle).fit_to_exact_size(drawn)
                        .sense(egui::Sense::click_and_drag()).alt_text(format!("Страница {} шаблона {}. Выделите текст перетаскиванием. Для работы без мыши используйте поиск и замену текста.", doc.page + 1, doc.title)));
                    let locate = |pos: egui::Pos2| (response.rect.clamp(pos) - response.rect.min) / scale;
                    if !doc.marking_zone && response.clicked() && let Some(mouse) = response.interact_pointer_pos() {
                        doc.clear_selection();
                        doc.point = Some(locate(mouse));
                    }
                    if response.drag_started()
                        && let Some(origin) = ui.input(|input| input.pointer.press_origin()) {
                        doc.clear_selection();
                        let start = locate(origin);
                        doc.drag = Some((start, start));
                    }
                    if (response.dragged() || response.drag_stopped())
                        && let Some((_, end)) = &mut doc.drag
                        && let Some(mouse) = response.interact_pointer_pos().or_else(|| ui.input(|input| input.pointer.latest_pos())) {
                        *end = locate(mouse);
                    }
                    if response.drag_stopped() && let Some((start, end)) = doc.drag.take() {
                        if doc.marking_zone {
                            let zone=office::Zone::new(doc.page,[start.x/original.x,start.y/original.y],[end.x/original.x,end.y/original.y]);
                            if zone.valid() { doc.template.protected.push(zone); doc.marking_zone=false; }
                        } else { selection_result = Some(doc.select(&self.office, ui.ctx(), start, end)); }
                    }
                    for z in doc.template.protected.iter().filter(|z|z.page==doc.page) {
                        let rect=egui::Rect::from_min_max(response.rect.min+egui::vec2(z.x0*drawn.x,z.y0*drawn.y),
                            response.rect.min+egui::vec2(z.x1*drawn.x,z.y1*drawn.y));
                        ui.painter().rect_filled(rect,0.0,egui::Color32::from_rgba_unmultiplied(190,40,55,37));
                        ui.painter().rect_stroke(rect,0.0,egui::Stroke::new(1.5,theme::ERROR),egui::StrokeKind::Inside);
                    }
                    if let Some((start, end)) = doc.drag {
                        let a = response.rect.min + start * scale;
                        let b = response.rect.min + end * scale;
                        let bounds = egui::Rect::from_two_pos(a, b).expand2(egui::vec2(0.0, 7.0));
                        ui.painter().rect_filled(bounds.intersect(response.rect), 2,
                            if doc.marking_zone { egui::Color32::from_rgba_unmultiplied(190,40,55,70) } else { egui::Color32::from_rgba_unmultiplied(255,202,53,105) });
                    }
                    if let Some(point) = doc.point {
                        let at = response.rect.min + point * scale;
                        ui.painter().circle_filled(at, 6.0, theme::SURFACE);
                        ui.painter().circle_filled(at, 4.0, theme::ACCENT);
                    }
                }
            });
        };
        if split || !show_controls {
            ui.painter().rect_filled(preview_rect, 0.0, theme::DESK);
            let mut preview=ui.new_child(egui::UiBuilder::new().id_salt("template_preview_panel")
                .max_rect(preview_rect.shrink(10.0)).layout(egui::Layout::top_down(egui::Align::Min)));
            preview.set_clip_rect(preview_rect.intersect(ui.clip_rect()));
            draw_preview(&mut preview);
        }
        if let Some(result) = result { self.report(result, "Шаблон обновлён"); }
        if let Some(result) = selection_result { self.report(result, "Текст выделен"); }
    }

    fn template_editor_screen(&mut self, ctx: &EguiContext) {
        if let Some((slot, editor)) = &mut self.template_editor {
            match editor.show(ctx) {
                Some(EditorAction::Cancel) => self.template_editor = None,
                Some(EditorAction::Save) => {
                    let saved = editor.save().and_then(|_| {
                        let old = self.docs[*slot].as_ref().context("Шаблон закрыт")?;
                        let mut updated = Doc::open(&self.office, ctx, old.template.document.clone())?;
                        updated.title.clone_from(&old.title);
                        updated.revision = old.revision;
                        updated.template.protected.clone_from(&old.template.protected);
                        for (tag, column) in &mut updated.template.fields {
                            *column = editor.bindings().get(tag).copied()
                                .or_else(|| old.template.fields.get(tag).copied().flatten());
                        }
                        self.docs[*slot] = Some(updated);
                        Ok(())
                    });
                    if let Err(error)=&saved { editor.set_error(error); }
                    if saved.is_ok() { self.template_editor = None; self.preview = None; }
                    self.report(saved, "Шаблон сохранён. Проверьте привязки новых полей.");
                }
                None => {}
            }
        }
    }

    fn output(&mut self, ui: &mut egui::Ui) {
        theme::page(ui, "3. Подготовка документов", "Проверьте подстановку и сохраните пакет DOCX и PDF");
        let mail_ready = self.mail.profile_confirmed(&self.draft);
        let Some(book) = &self.book else {
            if theme::empty(ui, "Для подготовки нужен XLSX", "Загрузите данные, чтобы сформировать документы.",
                |ui| theme::primary(ui, true, "К таблице").clicked()) { self.tab = Tab::Data; }
            return;
        };
        let headers = book.headers();
        let row = book.row;
        let selected = row > book.header && row < book.cells.len();
        let has_rows = book.header + 1 < book.cells.len();
        let complete_draft = !self.draft.recipients.is_empty() && !self.draft.subject.trim().is_empty();
        let count = book.cells.iter().skip(book.header + 1).filter(|row| row.iter().any(|value| !value.trim().is_empty())).count();
        theme::card(ui, |ui| {
            ui.label(RichText::new("Что нужно получить?").size(18.0).strong());
            ui.horizontal_wrapped(|ui| {
                if theme::tab(ui, self.output_mail, "Документы + письма").clicked() { self.output_mail = true; }
                if theme::tab(ui, !self.output_mail, "Только DOCX и PDF").clicked() { self.output_mail = false; }
            });
            ui.label(RichText::new(if self.output_mail { "Сначала проверим вложения; ничего не отправится автоматически." } else { "Сохраним файлы, не создавая почтовую очередь." }).color(theme::MUTED));
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.strong("Объём пакета");
                ui.radio_value(&mut self.output_all, true, format!("Все записи ({count})"));
                ui.radio_value(&mut self.output_all, false, format!("Выбранная строка ({})", row + 1));
            });
        });
        let fields_ready = self.docs.iter().flatten().all(|doc| doc.template.fields.values().all(Option::is_some));
        let ready = self.docs[0].is_some() && (self.docs[1].is_none() || self.rule_column.is_some()) && self.job.is_none() && fields_ready;
        let scope_ready = if self.output_all { has_rows && count > 0 } else { selected };
        let mode_ready = !self.output_mail || (mail_ready && complete_draft);
        let mut selection = None;
        theme::card(ui, |ui| {
            ui.label(RichText::new("Готовность к формированию").size(18.0).strong());
            ui.horizontal_wrapped(|ui| {
                if self.docs[0].is_some() { theme::status(ui, "Шаблон загружен", theme::GREEN, theme::GREEN_BG); }
                else if ui.button("Выбрать DOCX").clicked() { self.tab = Tab::Templates; }
                if fields_ready { theme::status(ui, "Поля связаны", theme::GREEN, theme::GREEN_BG); }
                else if ui.button("Связать поля шаблона").clicked() { self.tab = Tab::Templates; }
                if self.output_mail && !mail_ready {
                    if ui.button("Настроить почту").clicked() { self.tab = Tab::Profile; }
                } else if self.output_mail { theme::status(ui, "Почта настроена", theme::GREEN, theme::GREEN_BG); }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(ready && selected, egui::Button::new("Предпросмотр строки")).clicked() {
                    selection = Some((Some(row), GenerationMode::Preview));
                }
                let label = if self.output_mail { "Сформировать пакет писем →" } else { "Сохранить документы →" };
                if theme::primary(ui, ready && scope_ready && mode_ready, label).clicked() {
                    selection = Some((if self.output_all { None } else { Some(row) },
                        if self.output_mail { GenerationMode::PrepareMail } else { GenerationMode::DocumentsOnly }));
                }
                if self.job.is_some() { ui.spinner(); ui.label("Формируем документы…"); }
            });
            if self.output_mail && !complete_draft { ui.label("Выберите столбцы адресатов и заполните тему письма ниже."); }
        });
        if self.output_mail {
            theme::card(ui, |ui| {
                ui.add_enabled_ui(self.job.is_none(), |ui| mail_ui::draft_delay_controls(ui,&mut self.draft));
                ui.label(RichText::new("Случайная задержка применяется между письмами. Её можно изменить и после подготовки пакета, на вкладке «Отправка».").small().color(theme::MUTED));
            });
            if let Some(result) = theme::card(ui, |ui| {
                egui::CollapsingHeader::new("Адресаты и текст письма").default_open(!complete_draft)
                    .show(ui, |ui| self.mail.draft_ui(ui, &mut self.draft, &headers)).body_returned.flatten()
            }) { self.report_message(result); }
        }
        theme::card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Имя файла");
            column_selector(ui, "output_name", &mut self.filename_column, &headers);
        });
        if self.docs[1].is_some() {
            ui.add_space(12.0);
            ui.strong("Когда использовать шаблон «По условию»");
            ui.horizontal_wrapped(|ui| {
                column_selector(ui, "rule_column", &mut self.rule_column, &headers);
                egui::ComboBox::from_id_salt("condition").selected_text(condition_name(self.condition))
                    .show_ui(ui, |ui| {
                        for item in [Condition::Filled, Condition::Empty, Condition::Equals] {
                            ui.selectable_value(&mut self.condition, item, condition_name(item));
                        }
                    });
                if self.condition == Condition::Equals {
                    ui.add(egui::TextEdit::singleline(&mut self.expected).hint_text("Значение"));
                }
            });
            ui.label("Для остальных строк используется основной шаблон.");
        }
        if self.docs[0].is_none() {
            if ui.link("Откройте основной шаблон DOCX").clicked() { self.tab = Tab::Templates; }
        }
        });
        if let Some((selection, mode)) = selection {
            let folder = if mode == GenerationMode::Preview {
                Some(self.workspace.path().to_owned())
            } else {
                let mut dialog = rfd::FileDialog::new().set_title("Выберите, где создать папку с документами");
                if let Some(parent) = self.last_output.as_deref().and_then(Path::parent) {
                    dialog = dialog.set_directory(parent);
                }
                dialog.pick_folder()
            };
            if let Some(folder) = folder {
                let started = self.start(ui.ctx(), folder, selection, mode);
                self.report(started, "Готовлю документы…");
            }
        }
        if let Some(path) = &self.last_output
            && ui.button("Открыть папку результата").clicked() {
            let result = std::process::Command::new("explorer.exe").arg(path).spawn().map(|_| ()).map_err(Into::into);
            self.report(result, "");
        }
        self.show_layout_warnings(ui);
    }

    fn row_preview_screen(&mut self, ctx:&EguiContext) {
        let Some((doc,pdf)) = &self.preview else { return; };
        let mut close=false;
        let mut result=None;
        egui::TopBottomPanel::top("row_preview_header").frame(theme::panel_frame(theme::SURFACE)).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("← К подготовке документов").clicked() { close=true; }
                ui.label(RichText::new("Предпросмотр строки").size(21.0).strong());
                ui.label(&doc.title);
                if ui.button("Открыть PDF на компьютере").clicked() {
                    result=Some(std::process::Command::new("explorer.exe").arg(pdf).spawn().map(|_|()).map_err(Into::into));
                }
            });
            if let Some(warning)=self.warnings.first() { ui.colored_label(theme::AMBER,&warning.note); }
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::DESK)).show(ctx, |ui| self.preview_pdf.show(ui,pdf));
        if ctx.input(|i|i.key_pressed(egui::Key::Escape)) { close=true; }
        if close { self.preview=None; self.preview_pdf.invalidate(); }
        if let Some(result)=result { self.report(result,""); }
    }

    fn start(&mut self, ctx: &EguiContext, destination: PathBuf, selected: Option<usize>, mode: GenerationMode) -> Result<()> {
        ensure!(self.job.is_none(), "Подготовка уже выполняется");
        if mode == GenerationMode::PrepareMail {
            ensure!(self.mail.profile_confirmed(&self.draft), "Сначала войдите в почтовый профиль");
        }
        let preview = mode == GenerationMode::Preview;
        ensure!(!preview || selected.is_some(), "Выберите строку для предпросмотра");
        let book = self.book.as_ref().context("Откройте XLSX")?;
        let values = book.values(&self.office)?;
        let row_indices: Vec<_> = (book.header + 1..values.len())
            .filter(|index| selected.is_none_or(|selected| selected == *index))
            .filter(|index| values[*index].iter().any(|value| !value.trim().is_empty())).collect();
        ensure!(!row_indices.is_empty(), "Нет заполненных строк для обработки");
        let mut prepared = BTreeMap::new();
        let delivery = if mode != GenerationMode::PrepareMail {
            None
        } else {
            for &index in &row_indices {
                if let Some(letter) = self.draft.render(index, &values[index], &self.mail.signature)
                    .with_context(|| format!("Строка {}", index + 1))? {
                    prepared.insert(index, letter);
                }
            }
            ensure!(!prepared.is_empty(), "Выберите столбец с адресами. У выбранных получателей должны быть указаны адреса.");
            let profile = self.draft.profile_id.clone().context("Выберите почтовый профиль")?;
            let (min, max) = self.draft.delay_bounds();
            Some((self.mail.delivery.root.clone(), profile, min, max))
        };
        let snapshot = tempfile::tempdir()?;
        let main = copy_template(&self.docs[0].as_ref().context("Откройте основной шаблон")?.template,
            snapshot.path().join("main.docx"))?;
        let alternative = match (&self.docs[1], self.rule_column) {
            (Some(doc), Some(column)) => Some((
                copy_template(&doc.template, snapshot.path().join("alternative.docx"))?,
                Rule { column, condition: self.condition, expected: self.expected.clone() },
            )),
            _ => None,
        };
        let slot_name = self.filename_column;
        let office = self.office.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        self.job = Some(receive);
        std::thread::spawn(move || {
            let result = (|| {
                let _snapshot = snapshot;
                let output = tempfile::Builder::new().prefix("Документы-").tempdir_in(destination)?;
                let mut preview_files = None;
                let mut queue_entries = Vec::new();
                let mut warnings = Vec::new();
                let count = row_indices.len();
                let main_layout = office.page_layout(&main.document);
                let alternate_layout = alternative.as_ref().map(|(template, _)| office.page_layout(&template.document));
                for index in row_indices {
                    let row = &values[index];
                    let template = match &alternative {
                        Some((template, rule)) if rule.matches(row) => template,
                        _ => &main,
                    };
                    let label = slot_name.map(|column| batch::cell(row, column)).unwrap_or_default();
                    let name = batch::output_name(index, label);
                    let docx = output.path().join(format!("{name}.docx"));
                    let pdf = output.path().join(format!("{name}.pdf"));
                    batch::prepare(&office, row, template, &docx, &pdf)
                        .with_context(|| format!("Строка {}", index + 1))?;
                    let before = if std::ptr::eq(template, &main) { &main_layout }
                        else { alternate_layout.as_ref().unwrap_or(&main_layout) };
                    let warning = match (before, office.page_layout(&docx)) {
                        (Ok(before), Ok(after)) => batch::layout_warning(before, &after, &template.protected),
                        _ => Some("Автоматическая проверка вёрстки недоступна. Проверьте вложение.".to_owned()),
                    };
                    if let Some(note) = &warning {
                        warnings.push(LayoutWarning { row: index, pdf: pdf.clone(), note: note.clone() });
                    }
                    if preview { preview_files = Some((docx, pdf)); }
                    if let Some(letter) = prepared.remove(&index) {
                        queue_entries.push((letter, format!("{name}.pdf"), warning));
                    }
                }
                let run = if let Some((root, profile, delay, delay_max)) = delivery {
                    let id = vault::identifier();
                    let folder = output.path().to_owned();
                    let label = format!("{} · {} писем", folder.file_name().unwrap_or_default().to_string_lossy(), queue_entries.len());
                    mail::stage(&root, &mail::Run { id: id.clone(), profile, folder, delay, delay_max, label }, &queue_entries)?;
                    Some(id)
                } else { None };
                Ok(Generated { folder: output.keep(), preview: preview_files, run, count, warnings })
            })();
            let _ = send.send(result);
            ctx.request_repaint();
        });
        Ok(())
    }

    fn show_layout_warnings(&mut self, ui: &mut egui::Ui) {
        if self.warnings.is_empty() { return; }
        let mut action = None;
        let mut refreshed = None;
        theme::surface(ui, theme::AMBER_BG, |ui| {
            ui.strong("Проверьте вёрстку");
            egui::ScrollArea::vertical().id_salt("layout-warnings").max_height(240.0).show(ui, |ui| {
                for item in &self.warnings {
                    ui.label(format!("Строка {}. {}", item.row + 1, item.note));
                    ui.horizontal_wrapped(|ui| {
                        let docx = item.pdf.with_extension("docx");
                        if ui.button("Редактировать DOCX…").clicked() {
                            action = Some((office::open_docx(&docx), "Сохраните DOCX в редакторе, затем обновите PDF"));
                        }
                        if ui.button("Обновить PDF из DOCX").clicked() {
                            let update = batch::review_pdf(&self.office, &docx, &item.pdf);
                            if update.is_ok() { refreshed = Some((docx, item.pdf.clone())); }
                            action = Some((update, "PDF обновлён. Проверьте результат"));
                        }
                        if ui.button("Открыть PDF").clicked() {
                            let opened = std::process::Command::new("explorer.exe").arg(&item.pdf).spawn()
                                .map(|_| ()).map_err(Into::into);
                            action = Some((opened, ""));
                        }
                    });
                }
            });
        });
        if let Some((docx, pdf)) = refreshed && self.preview.as_ref().is_some_and(|(_, current)| *current == pdf) {
            match Doc::open(&self.office, ui.ctx(), docx) {
                Ok(doc) => self.preview = Some((doc, pdf)),
                Err(error) => action = Some((Err(error), "")),
            }
        }
        if let Some((result, message)) = action { self.report(result, message); }
    }
}

impl eframe::App for Mailer {
    fn update(&mut self, ctx: &EguiContext, _: &mut eframe::Frame) {
        if let Some(result) = self.mail.poll(ctx) {
            self.report_message(result);
        }
        self.poll_generation(ctx);
        self.draw(ctx);
    }
}

impl Mailer {
    fn poll_generation(&mut self, ctx:&EguiContext) {
        if let Some(job) = &self.job {
            match job.try_recv() {
                Ok(Ok(generated)) => {
                    self.job = None;
                    self.warnings = if generated.run.is_none() { generated.warnings } else { Vec::new() };
                    if let Some((document, pdf)) = generated.preview {
                        match Doc::open(&self.office, ctx, document) {
                            Ok(doc) => {
                                self.preview = Some((doc, pdf));
                                self.report(Ok(()), "Предпросмотр готов");
                            }
                            Err(error) => self.report(Err(error), ""),
                        }
                    } else if let Some(id) = generated.run {
                        self.last_output = Some(generated.folder);
                        match self.mail.select_run(id) {
                            Ok(()) => {
                                let review = self.mail.active_review_count();
                                let all_review = self.mail.review_count();
                                if !self.mail.modal_open() && self.template_editor.is_none() {
                                    self.tab = if review > 0 { Tab::Review } else { Tab::Mail };
                                }
                                self.report(Ok(()), &format!("Новый пакет: {} файлов · на проверке: {review}. Всего на проверке: {all_review}.", generated.count));
                            }
                            Err(error) => self.report(Err(error), ""),
                        }
                    } else {
                        self.report(Ok(()), &format!("Документы готовы. {}", generated.folder.display()));
                        self.last_output = Some(generated.folder);
                    }
                }
                Ok(Err(error)) => {
                    self.job = None;
                    self.report(Err(error), "");
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.job = None;
                    self.report(Err(anyhow::anyhow!("Обработка прервана")), "");
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
    }

    fn draw(&mut self, ctx: &EguiContext) {
        if self.template_editor.is_some() { self.template_editor_screen(ctx); return; }
        if self.mail.editor_open() {
            if let Some(result)=self.mail.editor_screen(ctx,&self.office) { self.report_message(result); }
            return;
        }
        if self.preview.is_some() { self.row_preview_screen(ctx); return; }
        if !self.mail.modal_open() && self.template_editor.is_none() {
            for (index, key) in [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6]
                .into_iter().enumerate() {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::ALT, key)) {
                    self.tab = Tab::ALL[index];
                }
            }
        }
        let wide = ctx.screen_rect().width() >= 1350.0 && ctx.screen_rect().height() >= 650.0;
        egui::TopBottomPanel::top("navigation")
            .frame(egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::symmetric(16, 8)))
            .show(ctx, |ui| self.navigation(ui, wide));
        if !self.status.is_empty() {
            egui::TopBottomPanel::bottom("status")
                .frame(egui::Frame::new().fill(if self.error { theme::ERROR_BG } else { theme::SURFACE })
                    .inner_margin(egui::Margin::symmetric(20, 9)))
                .show(ctx, |ui| {
                    if self.error {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Ошибка").strong().color(theme::ERROR));
                            ui.label(&self.status);
                        });
                    } else {
                        ui.label(RichText::new(&self.status).color(theme::MUTED));
                    }
                });
        }
        if wide {
            egui::SidePanel::left("workspace_navigation").resizable(false).exact_width(212.0)
                .frame(egui::Frame::new().fill(theme::NAV).inner_margin(egui::Margin::symmetric(10, 14)))
                .show(ctx, |ui| {
                    ui.label(RichText::new("РАБОЧИЙ ПРОЦЕСС").size(11.0).strong().color(theme::MUTED));
                    ui.add_space(5.0);
                    for tab in [Tab::Data, Tab::Templates, Tab::Output, Tab::Review, Tab::Mail] {
                        let detail = match tab {
                            Tab::Data if self.book.is_some() => "Данные загружены",
                            Tab::Data => "1 · Импорт Excel",
                            Tab::Templates if self.docs[0].is_some() => "Шаблон загружен",
                            Tab::Templates => "2 · DOCX и поля",
                            Tab::Output => "3 · Пакет документов",
                            Tab::Review => "4 · PDF и правки",
                            Tab::Mail => "5 · Очередь писем",
                            _ => "",
                        };
                        if theme::navigation_row(ui, self.tab == tab, tab.label(), detail).on_hover_text(format!("Alt+{}", tab as usize + 1)).clicked() { self.tab = tab; }
                    }
                    ui.add_space(12.0);
                    ui.separator();
                    ui.label(RichText::new("НАСТРОЙКИ").size(11.0).strong().color(theme::MUTED));
                    let detail = if self.mail.profile_confirmed(&self.draft) { "Почта настроена" } else { "SMTP и IMAP" };
                    if theme::navigation_row(ui, self.tab == Tab::Profile, Tab::Profile.label(), detail).clicked() { self.tab = Tab::Profile; }
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                        ui.label(RichText::new("Document Mailer").small().color(theme::MUTED));
                        ui.label(RichText::new("Alt+1–6 · разделы").small().color(theme::MUTED));
                    });
                });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::CANVAS)
            .inner_margin(egui::Margin::symmetric(14, 12))).show(ctx, |ui| {
            // Scroll only forms; workspaces have bounded panels and individual scrolling.
            if self.tab == Tab::Review {
                let (go_send, result) = self.mail.review_ui(ui, &self.office);
                if let Some(result) = result { self.report_message(result); }
                if go_send { self.tab = Tab::Mail; }
            } else if self.tab == Tab::Mail && ui.available_height() >= 480.0 && ui.available_width() >= 710.0 {
                self.send_screen(ui);
            } else if self.tab == Tab::Data && ui.available_height() >= 410.0 {
                self.data(ui);
            } else if self.tab == Tab::Templates {
                self.templates(ui);
            } else {
                egui::ScrollArea::vertical().id_salt(("main_screen", self.tab as usize))
                    .auto_shrink([false, false]).show(ui, |ui| match self.tab {
                        Tab::Profile => self.profile(ui),
                        Tab::Data => self.data(ui),
                        Tab::Templates => self.templates(ui),
                        Tab::Output => self.output(ui),
                        Tab::Mail => self.send_screen(ui),
                        Tab::Review => (),
                    });
            }
        });
    }

    fn send_screen(&mut self, ui: &mut egui::Ui) {
        let (prepare, review, result) = self.mail.ui(ui, &mut self.draft, self.job.is_some());
        if let Some(result) = result { self.report_message(result); }
        if prepare { self.tab = Tab::Output; }
        if review { self.tab = Tab::Review; }
    }

    fn navigation(&mut self, ui: &mut egui::Ui, wide: bool) {
        let menu = |app: &mut Self, ui: &mut egui::Ui| {
            app.project_menu(ui);
            let old = app.appearance;
            ui.menu_button(format!("Вид · {:.0}%", ui.ctx().zoom_factor() * 100.0), |ui| {
                ui.strong("Масштаб интерфейса");
                ui.horizontal_wrapped(|ui| {
                    for zoom in [85, 100, 115, 130, 150] {
                        ui.selectable_value(&mut app.appearance.zoom, zoom, format!("{zoom}%"));
                    }
                });
                ui.checkbox(&mut app.appearance.high_contrast, "Усиленный контраст");
                ui.separator();
                ui.label("Tab — переход между элементами");
                ui.label("Alt + 1–6 — смена раздела");
            });
            if app.appearance != old {
                app.appearance.apply(ui.ctx());
                if let Ok(bytes) = serde_json::to_vec(&app.appearance) {
                    let _ = std::fs::write(app.mail.delivery.root.join("display.json"), bytes);
                }
            }
        };
        let brand = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                let envelope = egui::Rect::from_center_size(mark.center(), egui::vec2(17.0, 12.0));
                let stroke = egui::Stroke::new(1.7_f32, theme::ACCENT);
                ui.painter().rect_filled(mark, 10, theme::PEACH);
                ui.painter().rect_stroke(envelope, 3, stroke, egui::StrokeKind::Inside);
                ui.painter().line_segment([envelope.left_top() + egui::vec2(2.0, 2.0), envelope.center() + egui::vec2(0.0, 1.0)], stroke);
                ui.painter().line_segment([envelope.center() + egui::vec2(0.0, 1.0), envelope.right_top() + egui::vec2(-2.0, 2.0)], stroke);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Document Mailer").size(18.0).strong());
                    ui.label(RichText::new("Документы и рассылка").size(11.0).color(theme::MUTED));
                });
            });
        };
        let tabs = |app: &mut Self, ui: &mut egui::Ui, sections: &[Tab]| {
            for &tab in sections {
                if theme::tab(ui, app.tab == tab, tab.label())
                    .on_hover_text(format!("{} · Alt+{}", tab.label(), tab as usize + 1)).clicked() {
                    app.tab = tab;
                }
            }
        };
        if wide {
            ui.horizontal(|ui| {
                brand(ui);
                ui.separator();
                let project = self.project_path.as_ref().and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Новый проект".into());
                ui.label(RichText::new(project).color(theme::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| menu(self, ui));
            });
        } else {
            ui.horizontal_wrapped(|ui| { brand(ui); menu(self, ui); });
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().button_padding.x = 9.0;
                ui.horizontal_wrapped(|ui| tabs(self, ui, &Tab::ALL));
            });
        }
    }

    fn project_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Проект", |ui| {
            if ui.button("Открыть проект…").clicked() {
                ui.close_menu();
                self.choose_project(ui.ctx());
            }
            if ui.add_enabled(self.project_path.is_some(), egui::Button::new("Сохранить")).clicked()
                && let Some(file) = self.project_path.clone() {
                ui.close_menu();
                let result = self.save_project(file);
                self.report(result, "Проект сохранён");
            }
            if ui.add_enabled(self.book.is_some(), egui::Button::new("Сохранить как…")).clicked() {
                ui.close_menu();
                if let Some(mut file) = rfd::FileDialog::new().add_filter("Проект", &["mailer"])
                    .set_file_name("Рассылка.mailer").save_file() {
                    if file.extension().is_none() { file.set_extension("mailer"); }
                    let result = self.save_project(file);
                    self.report(result, "Проект сохранён");
                }
            }
        });
    }

    fn report_message(&mut self, result: Result<String>) {
        match result {
            Ok(message) => self.report(Ok(()), &message),
            Err(error) => self.report(Err(error), ""),
        }
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right || left.canonicalize().ok().zip(right.canonicalize().ok()).is_some_and(|(a, b)| a == b)
}

fn copy_template(template: &Template, path: PathBuf) -> Result<Template> {
    std::fs::copy(&template.document, &path)?;
    Ok(Template { document: path, fields: template.fields.clone(), protected: template.protected.clone() })
}

fn apply_field(doc: &mut Doc, office: &Office, ctx: &EguiContext, workspace: &Path,
    slot: usize, commands: Vec<serde_json::Value>, tag: String, column: usize) -> Result<()> {
    doc.change(office, ctx, workspace, slot, commands, &tag)?;
    let binding = doc.template.fields.get_mut(&tag).context("Не удалось вставить поле. Проверьте позицию или текст.")?;
    *binding = Some(column);
    Ok(())
}

fn available_tag(doc: &Doc, column: usize, header: &str) -> String {
    let label = header.rsplit_once(" (").map(|(label, _)| label).unwrap_or(header);
    let label: String = label.chars().filter(|ch| !matches!(ch, '{' | '}') && !ch.is_control()).take(60).collect();
    let label = if label.trim().is_empty() { format!("Столбец {}", column + 1) } else { label };
    (1..).map(|index| if index == 1 { format!("{{{{{label}}}}}") } else { format!("{{{{{label} {index}}}}}") })
        .find(|tag| !doc.template.fields.contains_key(tag) && !doc.editor_fields.contains_key(tag)).expect("available field name")
}

fn column_selector(ui: &mut egui::Ui, id: impl std::hash::Hash, value: &mut Option<usize>, headers: &[String]) {
    let current = value.and_then(|column| headers.get(column)).map(String::as_str).unwrap_or("Выберите столбец");
    egui::ComboBox::from_id_salt(id).selected_text(current).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "Выберите столбец");
        for (index, header) in headers.iter().enumerate() {
            ui.selectable_value(value, Some(index), header);
        }
    });
}

fn template_bar<R>(ui:&mut egui::Ui, compact:bool, content:impl FnOnce(&mut egui::Ui)->R)->R {
    egui::Frame::new().fill(theme::SURFACE).stroke(egui::Stroke::new(1.0,theme::LINE))
        .corner_radius(10).inner_margin(if compact {7} else {14}).show(ui, |ui| {
            ui.set_min_width(ui.available_width()); content(ui)
        }).inner
}

/// The full value is available in the menu and tooltip; the closed selector never widens a pane.
fn bounded_column_selector(ui: &mut egui::Ui, id: impl std::hash::Hash, value: &mut Option<usize>, headers: &[String]) {
    let current = value.and_then(|column| headers.get(column)).map(String::as_str).unwrap_or("Выберите столбец").to_owned();
    let width=ui.available_width().max(60.0);
    egui::ComboBox::from_id_salt(id).width(width).truncate().selected_text(&current).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "Выберите столбец");
        for (index, header) in headers.iter().enumerate() {
            ui.selectable_value(value, Some(index), header);
        }
    }).response.on_hover_text(current);
}

fn condition_name(condition: Condition) -> &'static str {
    match condition { Condition::Filled => "Заполнен", Condition::Empty => "Пуст", Condition::Equals => "Равен" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn dragging_in_the_document_preview_selects_text_for_the_field_action() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().join("mail"))?;
        let ctx = EguiContext::default();
        ctx.enable_accesskit();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        let source = directory.path().join("selection.docx");
        office::make_text_fixture(&source, "Ivan Petrov, Ivan Petrov")?;
        let [start_point, end_point] = office::text_fixture_points(&source, "Ivan Petrov")?;
        let doc = Doc::open_template(&app.office, &ctx, &source, app.workspace.path())?;
        let width = doc.image.as_ref().unwrap().size_vec2().x / office::WORD_RENDER_SCALE;
        app.docs[0] = Some(doc);
        app.tab = Tab::Templates;
        app.column = Some(0);
        app.book = Some(Book {
            path: directory.path().join("unused.xlsx"), sheets: vec![Sheet { name: "Данные".into(), end: "A2".into() }],
            active: 0, cells: vec![vec!["ФИО".into()], vec!["Тестовый получатель".into()]],
            edits: BTreeMap::new(), header: 0, row: 1,
        });
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 1000.0));
        let mut step = |events| ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| app.draw(ctx));
        let _ = step(vec![]);
        let _ = step(vec![]);
        let output = step(vec![]);
        let tree = output.platform_output.accesskit_update.context("Нет дерева доступности")?;
        let page = tree.nodes.iter().find_map(|(_, node)| {
            node.label().filter(|label| label.starts_with("Страница 1 шаблона"))?;
            node.bounds()
        }).context("Не найден предпросмотр шаблона")?;
        let scale = (page.x1 - page.x0) as f32 / width;
        let locate = |x: f32, y: f32| egui::pos2(page.x0 as f32 + x * scale, page.y0 as f32 + y * scale);
        let start = locate(start_point.0, start_point.1);
        let end = locate(end_point.0, end_point.1);
        let _ = step(vec![egui::Event::PointerMoved(start), pointer(start, true)]);
        let _ = step(vec![egui::Event::PointerMoved(end)]);
        let _ = step(vec![pointer(end, false)]);
        let output = step(vec![]);
        let tree = output.platform_output.accesskit_update.context("Нет дерева выделения")?;
        let button = tree.nodes.iter().find_map(|(_, node)| {
            node.label().filter(|label| *label == "Заменить выделение полем")?;
            node.bounds()
        }).context("Перетаскивание не включило замену поля")?;
        let click = egui::pos2(((button.x0 + button.x1) * 0.5) as f32, ((button.y0 + button.y1) * 0.5) as f32);
        let _ = step(vec![egui::Event::PointerMoved(click), pointer(click, true)]);
        let _ = step(vec![pointer(click, false)]);
        let doc = app.docs[0].as_ref().context("Шаблон закрыт")?;
        assert_eq!(doc.template.fields.get("{{ФИО}}"), Some(&Some(0)));
        assert_eq!(app.office.word_text(&doc.template.document)?.trim(), "{{ФИО}}, Ivan Petrov");
        assert_eq!(app.office.word_text(&source)?.trim(), "Ivan Petrov, Ivan Petrov");
        Ok(())
    }

    #[test]
    fn section_navigation_is_accessible_on_wide_and_compact_layouts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().to_owned())?;
        let ctx = EguiContext::default();
        ctx.enable_accesskit();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        for (width, zoom) in [(1180.0, 100), (570.0, 150)] {
            app.appearance.zoom = zoom;
            app.appearance.apply(&ctx);
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
            let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| app.draw(ctx));
            let tree = output.platform_output.accesskit_update.context("Нет дерева доступности")?;
            for tab in Tab::ALL {
                let node = tree.nodes.iter().find(|(_, node)| node.label() == Some(tab.label()))
                    .with_context(|| format!("Нет раздела {}", tab.label()))?;
                let bounds = node.1.bounds().context("У раздела нет границ")?;
                assert!(bounds.x0 >= 0.0 && bounds.x1 <= f64::from(width), "{bounds:?}");
            }
            let input = egui::RawInput {
                screen_rect: Some(rect), modifiers: egui::Modifiers::ALT,
                events: vec![egui::Event::Key { key: egui::Key::Num3, physical_key: None,
                    pressed: true, repeat: false, modifiers: egui::Modifiers::ALT }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.draw(ctx));
            assert!(app.tab == Tab::Output);
        }
        Ok(())
    }

    #[test]
    fn new_batch_appears_and_ready_letters_can_be_selected_for_sending() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().join("mail"))?;
        let ctx = EguiContext::default();
        ctx.enable_accesskit();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        let run = mail::Run {
            id: "batch".into(), profile: "test".into(), folder: directory.path().to_owned(),
            delay: 12, delay_max: 22, label: "Проверочный пакет".into(),
        };
        let letter = mail::Letter { row: 1, recipients: vec!["receiver@example.test".into()],
            subject: "Документ".into(), body: String::new() };
        mail::stage(&app.mail.delivery.root, &run, &[
            (letter.clone(), "ready.pdf".into(), None),
            (letter, "review.pdf".into(), Some("Проверьте вёрстку".into())),
        ])?;
        app.mail.select_run(run.id)?;
        app.tab = Tab::Mail;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(920.0, 620.0));
        let mut step = |events| ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| app.draw(ctx));
        let mut capture=crate::ui_snapshot::Capture::default();
        let initial=step(vec![]);
        capture.update(&initial.textures_delta); capture.free(&initial.textures_delta);
        let output = step(vec![]);
        capture.update(&output.textures_delta);
        if let Some(dir)=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR") {
            capture.save(&ctx,&output,[920,620],&PathBuf::from(dir).join("queue-920x620.png"))?;
        }
        let tree = output.platform_output.accesskit_update.context("Нет дерева доступности")?;
        let bounds = |label| tree.nodes.iter().find(|(_, node)| node.label() == Some(label))
            .and_then(|(_, node)| node.bounds()).with_context(|| format!("Нет элемента {label}; доступны: {:?}",tree.nodes.iter().filter_map(|(_,n)|n.label()).collect::<Vec<_>>()));
        let min=bounds("Минимальная пауза, секунды")?;
        let max=bounds("Максимальная пауза, секунды")?;
        let send = bounds("Отправить письма (1)…")?;
        for timing in [min,max] {
            assert!(timing.y1 <= send.y0 && timing.y1<=620.0 && timing.x0>=0.0 && timing.x1<=920.0, "Настройки паузы скрыты: {timing:?}");
        }
        assert!(send.y1 <= bounds("Открыть папку пакета")?.y0);
        let first_letter=bounds("2 · receiver@example.test")?;
        assert!(first_letter.y1<=620.0, "Очередь закрыта верхними настройками: {first_letter:?}");
        let min_point=egui::pos2(((min.x0+min.x1)*0.5) as f32,((min.y0+min.y1)*0.5) as f32);
        let _=step(vec![egui::Event::PointerMoved(min_point),pointer(min_point,true)]);
        let moved=min_point+egui::vec2(8.0,0.0);
        let _=step(vec![egui::Event::PointerMoved(moved)]);
        let _=step(vec![egui::Event::PointerMoved(moved+egui::vec2(6.0,0.0))]);
        let _=step(vec![pointer(moved+egui::vec2(6.0,0.0),false)]);
        let point = egui::pos2(((send.x0 + send.x1) * 0.5) as f32, ((send.y0 + send.y1) * 0.5) as f32);
        let _ = step(vec![egui::Event::PointerMoved(point), pointer(point, true)]);
        let _ = step(vec![pointer(point, false)]);
        assert!(app.mail.modal_open());
        let persisted=app.mail.delivery.runs()?.into_iter().find(|r|r.id=="batch").unwrap();
        assert!(persisted.delay>12 && persisted.delay_max>=persisted.delay,"Пауза не сохранилась после изменения из интерфейса");
        assert_eq!(app.mail.delivery.entries("batch")?[0].state, "pending");
        Ok(())
    }

    #[test]
    fn documents_and_preview_do_not_require_a_mail_profile() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().join("mail"))?;
        let ctx = EguiContext::default();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        for mode in [GenerationMode::DocumentsOnly, GenerationMode::Preview] {
            let message = app.start(&ctx, directory.path().to_owned(), Some(1), mode).unwrap_err().to_string();
            assert!(message.contains("XLSX"), "{message}");
        }
        let message = app.start(&ctx, directory.path().to_owned(), Some(1), GenerationMode::PrepareMail).unwrap_err().to_string();
        assert!(message.contains("почтовый профиль"), "{message}");
        assert!(app.mail.delivery.runs()?.is_empty());
        Ok(())
    }

    #[test]
    fn review_workspace_shows_multiple_attachments_and_entire_pdf_at_desktop_sizes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().join("mail"))?;
        let ctx = EguiContext::default();
        ctx.enable_accesskit();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        let source = directory.path().join("source.docx");
        let doc = directory.path().join("sample.docx");
        let pdf = directory.path().join("sample.pdf");
        office::make_text_fixture(&source, "СЕРТИФИКАТ")?;
        app.office.patch_doc(&source, &[&doc], vec![
            serde_json::json!({"command":"select.all", "params":{}}),
            serde_json::json!({"command":"format.size", "params":{"size":32}}),
            serde_json::json!({"command":"format.bold", "params":{}}),
            serde_json::json!({"command":"para.alignCenter", "params":{}}),
            serde_json::json!({"command":"caret.docEnd", "params":{}}),
            serde_json::json!({"command":"text.newParagraph", "params":{}}),
            serde_json::json!({"command":"format.size", "params":{"size":14}}),
            serde_json::json!({"command":"text.insert", "params":{"text":"Тестовый получатель", "raw":true}}),
            serde_json::json!({"command":"text.newParagraph", "params":{}}),
            serde_json::json!({"command":"text.insert", "params":{"text":"Документ для проверки вёрстки. Демонстрационные данные.", "raw":true}}),
        ])?;
        app.office.strict_pdf(&doc, &pdf)?;
        let mut items = Vec::new();
        for i in 1..=13 {
            let name = format!("{:02} - Получатель {:02}.pdf", i, i);
            std::fs::copy(&pdf, directory.path().join(&name))?;
            items.push((mail::Letter{row:i, recipients: vec![format!("recipient{i}@example.test")], subject:"Сертификат".into(), body:"Здравствуйте! Ваш документ во вложении.".into()}, name, Some("Текст пересекает защищённую область на стр. 1.".into())));
        }
        mail::stage(&app.mail.delivery.root, &mail::Run { id:"demo".into(), profile:"test".into(), folder:directory.path().to_owned(), delay:12, delay_max:22, label:"Демонстрационный пакет · 13 писем".into() }, &items)?;
        app.mail.select_run("demo".into())?;
        app.tab = Tab::Review;
        let snapshot_dir = std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR").map(PathBuf::from);
        let mut capture = crate::ui_snapshot::Capture::default();
        let mut layout_errors = Vec::new();
        for (width, height) in [(1366_u32, 768_u32), (1920,1080), (920,650)] {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let output = loop {
                let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| app.draw(ctx));
                capture.update(&output.textures_delta);
                if app.mail.preview_ready_for_snapshot() { break output; }
                capture.free(&output.textures_delta);
                ensure!(std::time::Instant::now() < deadline, "PDF не появился в предпросмотре");
                std::thread::sleep(std::time::Duration::from_millis(25));
            };
            // Run one additional settled frame so both panels reflect the actual remaining viewport.
            capture.free(&output.textures_delta);
            let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| app.draw(ctx));
            capture.update(&output.textures_delta);
            let tree = output.platform_output.accesskit_update.as_ref().context("Нет дерева доступности PDF")?;
            let page = tree.nodes.iter().find(|(_, n)| n.label() == Some("Страница PDF-вложения"))
                .and_then(|(_, n)| n.bounds()).context("PDF не отображается")?;
            if !(page.x0 >= 0.0 && page.y0 >= 0.0 && page.x1 <= width as f64 + 1.0 && page.y1 <= height as f64 + 1.0) {
                layout_errors.push(format!("PDF обрезан при {width}x{height}: {page:?}"));
            }
            if !(page.x1 - page.x0 > 130.0 && page.y1 - page.y0 > 180.0) {
                layout_errors.push(format!("PDF стал слишком маленьким при {width}x{height}: {page:?}"));
            }
            if width >= 1366 {
                let visible = tree.nodes.iter().filter(|(_, n)| n.label().is_some_and(|label| label.ends_with(".pdf") && label.contains("Получатель")))
                    .filter(|(_, n)| n.bounds().is_some_and(|b| b.y0 >= 0.0 && b.y1 <= height as f64 && b.x0 >= 0.0 && b.x1 <= width as f64)).count();
                if visible < 5 { layout_errors.push(format!("Видно только {visible} вложений при {width}x{height}")); }
            }
            if let Some(dir) = &snapshot_dir { capture.save(&ctx, &output, [width,height], &dir.join(format!("review-{width}x{height}.png")))?; }
            capture.free(&output.textures_delta);
        }
        // Capture every viewport even if an earlier geometry assertion would have failed.
        // Take the other workspace screens with the same synthetic project, not private files.
        if let Some(dir) = &snapshot_dir {
            app.book = Some(Book { path: directory.path().join("Демо.xlsx"), sheets: vec![Sheet { name:"Получатели".into(), end:"C14".into() }], active:0,
                cells: std::iter::once(vec!["ФИО".into(),"Email".into(),"Номинация".into()]).chain((1..=13).map(|i|vec![format!("Получатель {i:02}"),format!("recipient{i}@example.test"),"Участник".into()])).collect(), edits:BTreeMap::new(),header:0,row:1 });
            app.docs[0] = Some(Doc::open(&app.office, &ctx, doc)?);
            app.draft.subject="Демонстрационное письмо".into();
            app.draft.recipients.insert(1);
            for (tab,name) in [(Tab::Data,"table"),(Tab::Templates,"template"),(Tab::Output,"generate"),(Tab::Mail,"queue")]{
                app.tab = tab;
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(1600.0,900.0));
                let initial = ctx.run(egui::RawInput { screen_rect:Some(rect), ..Default::default() }, |ctx| app.draw(ctx));
                capture.update(&initial.textures_delta); capture.free(&initial.textures_delta);
                let output = ctx.run(egui::RawInput { screen_rect:Some(rect), ..Default::default() }, |ctx| app.draw(ctx));
                capture.update(&output.textures_delta); capture.save(&ctx,&output,[1600,900],&dir.join(format!("{name}.png")))?; capture.free(&output.textures_delta);
            }
        }
        ensure!(layout_errors.is_empty(), "{}", layout_errors.join("\n"));
        Ok(())
    }

    #[test]
    fn new_clean_batch_does_not_inherit_the_previous_batch_review_count() -> Result<()> {
        let folder=tempfile::tempdir()?;
        let ctx=EguiContext::default();
        let mut app=Mailer::with_mail(&ctx,mail_ui::Screen::with_delivery(mail::Delivery::open_at(folder.path().join("mail"))?)?)?;
        let letter=mail::Letter{row:1,recipients:vec!["fixture@example.test".into()],subject:"Тест".into(),body:String::new()};
        for (id,warning) in [("old",Some("Старое замечание".into())),("new",None)] {
            mail::stage(&app.mail.delivery.root,&mail::Run{id:id.into(),profile:"test".into(),folder:folder.path().to_owned(),delay:12,delay_max:22,label:id.into()},&[(letter.clone(),format!("{id}.pdf"),warning)])?;
        }
        let (send,recv)=mpsc::channel(); app.job=Some(recv);
        send.send(Ok(Generated{folder:folder.path().to_owned(),preview:None,run:Some("new".into()),count:1,warnings:Vec::new()}))?;
        app.poll_generation(&ctx);
        assert_eq!(app.mail.active_review_count(),0);
        assert_eq!(app.mail.review_count(),1);
        assert!(app.tab==Tab::Mail && app.status.contains("на проверке: 0"),"{}",app.status);
        Ok(())
    }

    #[test]
    fn populated_template_resizes_without_crushing_preview_or_toolbar() -> Result<()> {
        let folder=tempfile::tempdir()?;
        let ctx=EguiContext::default(); ctx.enable_accesskit();
        // Font texture is initialized by with_mail; retain every delta from then on.
        let _=ctx.run(egui::RawInput{max_texture_side:Some(4096),..Default::default()}, |_|{});
        let mut app=Mailer::with_mail(&ctx,mail_ui::Screen::with_delivery(mail::Delivery::open_at(folder.path().join("mail"))?)?)?;
        let path=folder.path().join("Демонстрационный диплом.docx");
        office::make_certificate_fixture(&path)?;
        let headers=vec!["Место".to_owned(),"Очень длинное наименование номинации конкурса".into(),"ФИО участника".into(),"Полное название образовательной организации".into(),"Фамилия имя отчество научного руководителя".into()];
        let mut doc=Doc::open_template(&app.office,&ctx,&path,app.workspace.path())?;
        doc.template.fields=headers.iter().enumerate().map(|(i,name)|(format!("{{{{{name}}}}}"),Some(i))).collect();
        doc.template.protected.push(office::Zone::new(0,[0.15,0.69],[0.8,0.75]));
        doc.zoom=DocumentZoom::Page;
        app.docs[0]=Some(doc);
        app.book=Some(Book{path:folder.path().join("demo.xlsx"),sheets:vec![Sheet{name:"Лист".into(),end:"E2".into()}],active:0,cells:vec![headers],edits:BTreeMap::new(),header:0,row:1});
        app.tab=Tab::Templates;
        let snapshot=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR").map(PathBuf::from);
        let mut cap=crate::ui_snapshot::Capture::default();
        for (w,h) in [(1920_u32,1080_u32),(1223,720),(1180,760),(920,650),(840,600),(1600,900)] {
            let screen=egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(w as f32,h as f32));
            // Same context and project across the resize, including previously allocated long fields.
            for _ in 0..2 {
                let o=ctx.run(egui::RawInput{screen_rect:Some(screen),max_texture_side:Some(4096),..Default::default()},|ctx|app.draw(ctx));
                cap.update(&o.textures_delta); cap.free(&o.textures_delta);
            }
            let o=ctx.run(egui::RawInput{screen_rect:Some(screen),max_texture_side:Some(4096),..Default::default()},|ctx|app.draw(ctx));
            cap.update(&o.textures_delta);
            if let Some(dir)=&snapshot { cap.save(&ctx,&o,[w,h],&dir.join(format!("template-resize-{w}x{h}.png")))?; }
            let tree=o.platform_output.accesskit_update.as_ref().context("Нет дерева шаблона")?;
            let bounds=|name:&str| tree.nodes.iter().find(|(_,n)|n.label().is_some_and(|s|s.starts_with(name))).and_then(|(_,n)|n.bounds()).with_context(||format!("Нет {name} при {w}x{h}"));
            let page=bounds("Страница 1 шаблона")?;
            assert!(page.x0>=0.0 && page.x1<=w as f64+1.0 && page.y0>=0.0 && page.y1<=h as f64+1.0 && page.x1-page.x0>=110.0 && page.y1-page.y0>=145.0,"Предпросмотр исчез или обрезан при {w}x{h}: {page:?}");
            for label in ["По ширине","Целая страница","Удобный"] {
                let b=bounds(label)?;
                assert!(b.x0>=0.0 && b.x1<=w as f64+1.0 && b.y1<=h as f64+1.0 && b.x1-b.x0>=45.0 && b.y1-b.y0<=54.0,"Кнопка {label} сломана при {w}x{h}: {b:?}");
            }
            cap.free(&o.textures_delta);
        }
        Ok(())
    }

    #[test]
    fn actual_template_editor_and_row_preview_use_full_workspaces() -> Result<()> {
        let directory=tempfile::tempdir()?;
        let delivery=mail::Delivery::open_at(directory.path().join("mail"))?;
        let ctx=EguiContext::default();
        ctx.enable_accesskit();
        let _ = ctx.run(egui::RawInput { max_texture_side: Some(4096), ..Default::default() }, |_| {});
        let mut app=Mailer::with_mail(&ctx,mail_ui::Screen::with_delivery(delivery)?)?;
        let source=directory.path().join("Демо.docx");
        let workbook=directory.path().join("demo.xlsx");
        office::make_certificate_fixture(&source)?;
        office::make_book_fixture(&workbook)?;
        app.book=Some(Book::open(&app.office,workbook)?);
        app.docs[0]=Some(Doc::open_template(&app.office,&ctx,&source,app.workspace.path())?);
        app.tab=Tab::Templates;
        app.output_mail=false;
        let size=[1920,1080];
        let screen=egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(size[0] as f32,size[1] as f32));
        let snapshot=std::env::var_os("DOCUMENT_MAILER_UI_SNAPSHOT_DIR").map(PathBuf::from);
        let mut capture=crate::ui_snapshot::Capture::default();
        fn frame(app:&mut Mailer,ctx:&EguiContext,screen:egui::Rect,capture:&mut crate::ui_snapshot::Capture,events:Vec<egui::Event>)->egui::FullOutput {
            app.poll_generation(ctx);
            let output=ctx.run(egui::RawInput{screen_rect:Some(screen),max_texture_side:Some(4096),events,..Default::default()},|ctx|app.draw(ctx));
            capture.update(&output.textures_delta);
            output
        }
        let bounds=|output:&egui::FullOutput,label:&str| -> Result<_> {
            output.platform_output.accesskit_update.as_ref().and_then(|tree|tree.nodes.iter()
                .find(|(_,n)|n.label().is_some_and(|text|text.starts_with(label))).and_then(|(_,n)|n.bounds()))
                .with_context(||format!("Нет элемента {label}"))
        };
        let mut step=|app:&mut Mailer,cap:&mut crate::ui_snapshot::Capture,events|frame(app,&ctx,screen,cap,events);
        let click=|app:&mut Mailer,cap:&mut crate::ui_snapshot::Capture,output:&egui::FullOutput,label:&str| -> Result<()> {
            let b=bounds(output,label)?;
            let pos=egui::pos2(((b.x0+b.x1)*0.5) as f32,((b.y0+b.y1)*0.5) as f32);
            cap.free(&output.textures_delta);
            let o=frame(app,&ctx,screen,cap,vec![egui::Event::PointerMoved(pos),pointer(pos,true)]);
            cap.free(&o.textures_delta);
            let o=frame(app,&ctx,screen,cap,vec![pointer(pos,false)]);
            cap.free(&o.textures_delta); Ok(())
        };
        let o=step(&mut app,&mut capture,vec![]); capture.free(&o.textures_delta);
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Страница 1 шаблона")?;
        assert!(page.x1-page.x0 >= 850.0,"Шаблон остался маленьким: {page:?}");
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("template-large.png"))?; }
        click(&mut app,&mut capture,&o,"Целая страница")?;
        let o=step(&mut app,&mut capture,vec![]);
        click(&mut app,&mut capture,&o,"Отметить защищённую область")?;
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Страница 1 шаблона")?;
        let pos=|x:f64,y:f64|egui::pos2((page.x0+(page.x1-page.x0)*x) as f32,(page.y0+(page.y1-page.y0)*y) as f32);
        let start=pos(0.18,0.69); let end=pos(0.82,0.75);
        capture.free(&o.textures_delta);
        for events in [vec![egui::Event::PointerMoved(start),pointer(start,true)],vec![egui::Event::PointerMoved(end)],vec![pointer(end,false)]] {
            let o=step(&mut app,&mut capture,events); capture.free(&o.textures_delta);
        }
        assert_eq!(app.docs[0].as_ref().unwrap().template.protected.len(),1,"Рамка не сохранилась");
        let o=step(&mut app,&mut capture,vec![]);
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("protected-zone.png"))?; }
        click(&mut app,&mut capture,&o,"Редактировать DOCX здесь")?;
        assert!(app.template_editor.is_some(),"Кнопка не открыла редактор");
        let o=step(&mut app,&mut capture,vec![]); capture.free(&o.textures_delta);
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Редактируемая страница DOCX")?;
        assert!(page.x1-page.x0 >= 850.0,"Редактор остался маленьким: {page:?}");
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("editor-large.png"))?; }
        click(&mut app,&mut capture,&o,"Целая страница")?;
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Редактируемая страница DOCX")?;
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("editor-fit-page.png"))?; }
        assert!(page.y0>=0.0 && page.y1<=1081.0 && page.y1-page.y0>=650.0,"Страница редактора обрезана или слишком мала: {page:?}");
        click(&mut app,&mut capture,&o,"← Закрыть")?;
        assert!(app.template_editor.is_none(),"Редактор не закрылся");
        app.tab=Tab::Output;
        let o=step(&mut app,&mut capture,vec![]); capture.free(&o.textures_delta);
        let o=step(&mut app,&mut capture,vec![]);
        click(&mut app,&mut capture,&o,"Предпросмотр строки")?;
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(30);
        loop {
            let o=step(&mut app,&mut capture,vec![]);
            if app.preview.is_some() && app.preview_pdf.ready_for_snapshot() {
                capture.free(&o.textures_delta); break;
            }
            capture.free(&o.textures_delta);
            ensure!(std::time::Instant::now()<deadline,"Предпросмотр не открылся: {}",app.status);
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Страница PDF-вложения")?;
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("row-preview.png"))?; }
        assert!(page.y0>=0.0 && page.y1<=1081.0 && page.y1-page.y0>=800.0,"Предпросмотр строки обрезан: {page:?}");
        click(&mut app,&mut capture,&o,"← К подготовке документов")?;
        assert!(app.preview.is_none() && app.tab==Tab::Output);
        // Open the same editor from a real queued attachment, not just the template tab.
        let attachment=directory.path().join("Диплом.docx");
        let pdf=attachment.with_extension("pdf");
        std::fs::copy(&source,&attachment)?;
        app.office.strict_pdf(&attachment,&pdf)?;
        mail::stage(&app.mail.delivery.root,&mail::Run { id:"editor-demo".into(), profile:"test".into(),
            folder:directory.path().to_owned(),delay:12,delay_max:22,label:"Демо".into() },
            &[(mail::Letter{row:1,recipients:vec!["recipient@example.test".into()],subject:"Диплом".into(),body:String::new()},
                "Диплом.pdf".into(),Some("Проверьте защищённую область.".into()))])?;
        app.mail.select_run("editor-demo".into())?;
        app.tab=Tab::Review;
        let o=step(&mut app,&mut capture,vec![]); capture.free(&o.textures_delta);
        let o=step(&mut app,&mut capture,vec![]);
        assert!(bounds(&o,"Открыть DOCX на ПК").is_ok(),"Нет внешнего редактора");
        click(&mut app,&mut capture,&o,"Исправить DOCX")?;
        assert!(app.mail.editor_open(),"Не открылся редактор вложения: {}",app.status);
        let o=step(&mut app,&mut capture,vec![]);
        click(&mut app,&mut capture,&o,"Целая страница")?;
        let o=step(&mut app,&mut capture,vec![]);
        let page=bounds(&o,"Редактируемая страница DOCX")?;
        if let Some(dir)=&snapshot { capture.save(&ctx,&o,size,&dir.join("review-editor-fit-page.png"))?; }
        assert!(page.y0>=0.0 && page.y1<=1081.0 && page.y1-page.y0>=760.0,"Редактор вложения обрезан: {page:?}");
        click(&mut app,&mut capture,&o,"← Закрыть")?;
        assert!(!app.mail.editor_open() && app.tab==Tab::Review);
        Ok(())
    }

    #[test]
    fn review_lists_files_from_multiple_batches_and_preserves_unrebuilt_edit() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = mail::Delivery::open_at(directory.path().join("mail"))?;
        for (index, id) in ["first", "second", "edited"].into_iter().enumerate() {
            mail::stage(&delivery.root, &mail::Run {
                id: id.into(), profile: "test".into(), folder: directory.path().to_owned(),
                delay: 12, delay_max: 22, label: id.into(),
            }, &[(mail::Letter {
                row: index + 1, recipients: vec!["receiver@example.test".into()],
                subject: "Документ".into(), body: String::new(),
            }, format!("{id}.pdf"), Some("Проверьте вёрстку".into()))])?;
        }
        let edited = delivery.entries("edited")?[0].id;
        delivery.require_review(edited, "review")?;
        let ctx = EguiContext::default();
        ctx.enable_accesskit();
        let mut app = Mailer::with_mail(&ctx, mail_ui::Screen::with_delivery(delivery)?)?;
        assert!(app.tab == Tab::Data);
        assert!(app.start(&ctx, directory.path().to_owned(), None, GenerationMode::PrepareMail)
            .unwrap_err().to_string().contains("почтовый профиль"));
        app.tab = Tab::Review;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1040.0, 900.0));
        let mut step = |events| ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| app.draw(ctx));
        let point = |output: &egui::FullOutput, label| -> Result<egui::Pos2> {
            let tree = output.platform_output.accesskit_update.as_ref().context("Нет дерева доступности")?;
            let bounds = tree.nodes.iter().find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                .and_then(|(_, node)| node.bounds()).with_context(|| format!("Нет элемента {label}"))?;
            Ok(egui::pos2(((bounds.x0 + bounds.x1) * 0.5) as f32, ((bounds.y0 + bounds.y1) * 0.5) as f32))
        };
        let _ = step(vec![]);
        let output = step(vec![]);
        for name in ["first.pdf", "second.pdf", "edited.pdf"] { point(&output, name)?; }
        let bulk = point(&output, "Отметить все PDF проверенными…")?;
        let _ = step(vec![egui::Event::PointerMoved(bulk), pointer(bulk, true)]);
        let _ = step(vec![pointer(bulk, false)]);
        let modal = step(vec![]);
        let confirm = point(&modal, "Подтвердить проверку")?;
        let _ = step(vec![egui::Event::PointerMoved(confirm), pointer(confirm, true)]);
        let _ = step(vec![pointer(confirm, false)]);
        assert_eq!(app.mail.delivery.entries("first")?[0].state, "pending");
        assert_eq!(app.mail.delivery.entries("second")?[0].state, "pending");
        assert_eq!(app.mail.delivery.entries("edited")?[0].state, "editing");
        Ok(())
    }
}
