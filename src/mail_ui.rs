use crate::{batch, doc_editor::{DocEditor, EditorAction}, pdf_preview::PdfPreview, mail::{self, Delivery, Draft, Entry, Run}, office::Office, theme, vault::{self, Profile}};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc}, time::Duration};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq)]
enum Action { Save, Choose, Forget, Send, Test }

const PROVIDERS: [(&str, &str, &str, &str); 3] = [
    ("Яндекс Почта", "smtp.yandex.ru", "imap.yandex.ru", "Sent"),
    ("Почта Mail.ru", "smtp.mail.ru", "imap.mail.ru", "Sent"),
    ("Gmail (gmail.com)", "smtp.gmail.com", "imap.gmail.com", "[Gmail]/Sent Mail"),
];

pub struct Screen {
    pub delivery: Delivery,
    pub signature: String,
    host: String,
    port: u16,
    starttls: bool,
    login: String,
    sender_address: String,
    sender_name: String,
    password: Zeroizing<String>,
    copy_sent: bool,
    imap_host: String,
    imap_port: u16,
    imap_folder: String,
    master: Zeroizing<String>,
    confirm_master: Zeroizing<String>,
    action: Option<Action>,
    runs: Vec<Run>,
    active: Option<String>,
    entries: Vec<Entry>,
    selected: Option<i64>,
    queue_query: String,
    queue_filter: String,
    test_address: String,
    retry_unknown: Option<i64>,
    choices: Option<Vec<(String, String)>>,
    confirmed_profile: Option<String>,
    approval_selection: Option<Vec<i64>>,
    review_selected: Option<i64>,
    review_show_ready: bool,
    review_query: String,
    pdf_preview: PdfPreview,
    editor: Option<(i64, String, std::path::PathBuf, DocEditor)>,
    worker: Option<(Arc<AtomicBool>, mpsc::Receiver<Result<String>>)>,
}

impl Screen {
    pub fn new() -> Result<Self> {
        Self::with_delivery(Delivery::open()?)
    }

    pub(crate) fn with_delivery(delivery: Delivery) -> Result<Self> {
        let signature = std::fs::read_to_string(delivery.root.join("signature.txt")).unwrap_or_default();
        let runs = delivery.runs()?;
        let active = runs.first().map(|run| run.id.clone());
        let entries = active.as_ref().map(|id| delivery.entries(id)).transpose()?.unwrap_or_default();
        let selected = entries.first().map(|entry| entry.id);
        Ok(Self {
            delivery, signature, host: String::new(), port: 465, starttls: false, login: String::new(),
            sender_address: String::new(), sender_name: String::new(), password: Zeroizing::default(),
            copy_sent: false, imap_host: String::new(), imap_port: 993, imap_folder: "Sent".into(),
            master: Zeroizing::default(), confirm_master: Zeroizing::default(), action: None,
            runs, active, entries, selected, queue_query: String::new(), queue_filter: String::new(), test_address: String::new(), retry_unknown: None, worker: None,
            choices: None, confirmed_profile: None, approval_selection: None,
            review_selected: None, review_show_ready: false, review_query: String::new(), pdf_preview: PdfPreview::default(), editor: None,
        })
    }

    pub fn select_run(&mut self, id: String) -> Result<()> {
        self.runs = self.delivery.runs()?;
        self.entries = self.delivery.entries(&id)?;
        self.selected = self.entries.first().map(|entry| entry.id);
        self.review_selected = self.entries.iter().find(|entry|matches!(entry.state.as_str(),"review"|"editing")).map(|entry|entry.id);
        self.active = Some(id);
        Ok(())
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Result<String>> {
        let (_, receive) = self.worker.as_ref()?;
        match receive.try_recv() {
            Ok(result) => {
                self.worker = None;
                let refresh = self.refresh();
                Some(result.and_then(|message| refresh.map(|_| message)))
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.worker = None;
                Some(Err(anyhow::anyhow!("Почтовая операция прервана")))
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(300));
                self.refresh().err().map(Err)
            }
        }
    }

    fn refresh(&mut self) -> Result<()> {
        if let Some(id) = &self.active { self.entries = self.delivery.entries(id)?; }
        Ok(())
    }

    pub fn modal_open(&self) -> bool {
        self.action.is_some() || self.choices.is_some() || self.retry_unknown.is_some() || self.approval_selection.is_some() || self.editor.is_some()
    }

    pub fn profile_confirmed(&self, draft: &Draft) -> bool {
        self.confirmed_profile.as_ref().is_some_and(|id| draft.profile_id.as_ref() == Some(id))
    }

    pub fn profile_ui(&mut self, ui: &mut egui::Ui, draft: &mut Draft) -> Option<Result<String>> {
        theme::card(ui, |ui| self.profile_form(ui, draft));
        self.dialogs(ui, draft)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, draft: &mut Draft, preparing: bool) -> (bool, bool, Option<Result<String>>) {
        let mut result = None;
        let mut prepare = false;
        let mut review = false;
        let short=ui.ctx().screen_rect().height()<750.0;
        if short {
            ui.label(egui::RichText::new("Отправка писем").size(23.0).strong());
            ui.spacing_mut().item_spacing.y=4.0;
            ui.spacing_mut().button_padding=egui::vec2(8.0,4.0);
            ui.spacing_mut().interact_size=egui::vec2(28.0,27.0);
        } else {
            theme::page(ui, "Отправка писем", "Проверьте адресатов и отправьте готовые письма.");
        }
        let card=egui::Frame::new().fill(theme::SURFACE)
            .stroke(egui::Stroke::new(1.0_f32,theme::LINE)).corner_radius(11)
            .inner_margin(if short { egui::Margin::same(8) } else {egui::Margin::same(14)});
        card.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if !self.runs.is_empty() {
                let mut next = self.active.clone();
                let title = self.active_run().map(|run| run.label.as_str()).unwrap_or("Выберите пакет");
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Пакет для отправки");
                    egui::ComboBox::from_id_salt("run").width(if short {220.0}else{320.0}).truncate().selected_text(title).show_ui(ui, |ui| {
                        for run in &self.runs {
                            ui.selectable_value(&mut next, Some(run.id.clone()), &run.label);
                        }
                    }).response.labelled_by(label.id);
                });
                if next != self.active && let Some(next) = next {
                    result = Some(self.select_run(next).map(|_| String::new()));
                }
            }
            if let Some(run) = self.active_run().cloned() {
                if !short { ui.separator(); }
                let mut min=run.delay;
                let mut max=run.delay_max;
                let changed=ui.add_enabled_ui(self.worker.is_none() && !preparing, |ui| {
                    delay_controls(ui,&mut min,&mut max)
                }).inner;
                if changed {
                    match self.delivery.set_run_delay(&run.id,min,max) {
                        Ok(()) => {
                            if let Some(current)=self.runs.iter_mut().find(|r|r.id==run.id) {
                                current.delay=min; current.delay_max=max;
                            }
                        }
                        Err(error)=>result=Some(Err(error)),
                    }
                }
                if !short { ui.label(egui::RichText::new("Настройка сохраняется для выбранного пакета. Во время отправки изменить её нельзя.").small().color(theme::MUTED)); }
            }
            let ready = self.ready_to_send();
            ui.horizontal_wrapped(|ui| {
                let label = if ready == 0 { "Отправить письма…".into() } else { format!("Отправить письма ({ready})…") };
                if theme::primary(ui, !preparing && self.worker.is_none() && ready > 0, label).clicked() {
                    self.action = Some(Action::Send);
                }
                let count = self.review_count();
                if count > 0 {
                    review = ui.button(format!("Проверить PDF ({count})")).clicked();
                }
                prepare = ui.button("К подготовке файлов").clicked();
                if let Some((stop, _)) = &self.worker {
                    if ui.button("Пауза после текущего письма").clicked() { stop.store(true, Ordering::Release); }
                    ui.spinner();
                } else if preparing { ui.spinner(); }
            });
            if self.runs.is_empty() {
                ui.label("После подготовки здесь появится пакет. Адресаты и вложения будут показаны ниже.");
            } else if ready == 0 && self.worker.is_none() && !preparing {
                ui.label("В выбранном пакете нет готовых к отправке писем. Проверьте статусы ниже.");
            }
        });
        if !self.runs.is_empty() {
            ui.add_space(5.0);
            if let Some(update) = self.queue(ui) { result = Some(update); }
        }
        let dialog = self.dialogs(ui, draft);
        (prepare, review, dialog.or(result))
    }

    pub fn draft_ui(&mut self, ui: &mut egui::Ui, draft: &mut Draft, headers: &[String]) -> Option<Result<String>> {
        if !draft_form(ui, draft, headers, &mut self.signature) { return None; }
        use std::io::Write;
        Some((|| {
            let mut file = tempfile::NamedTempFile::new_in(&self.delivery.root)?;
            file.write_all(self.signature.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist(self.delivery.root.join("signature.txt"))?;
            Ok("Подпись сохранена на этом компьютере".into())
        })())
    }

    fn dialogs(&mut self, ui: &mut egui::Ui, draft: &mut Draft) -> Option<Result<String>> {
        let mut result = None;
        if let Some(action) = self.action {
            let mut accept = false;
            let mut close = false;
            let new_vault = !self.delivery.vault_path().is_file() && action == Action::Save;
            let title = if new_vault { "Создание хранилища" } else { "Разблокировка хранилища" };
            egui::Modal::new(egui::Id::new("unlock")).show(ui.ctx(), |ui| {
                ui.heading(if action == Action::Send { "Подтвердите отправку" } else { title });
                ui.label(match action {
                    Action::Save => "Сохранить профиль в зашифрованном хранилище.",
                    Action::Choose => "Показать сохранённые почтовые профили.",
                    Action::Forget => "Удалить выбранный профиль из хранилища. Письма в его очереди сохранятся.",
                    Action::Send => "Введите мастер-пароль, чтобы отправить готовые письма из выбранного пакета.",
                    Action::Test => "Отправить одно тестовое письмо на указанный адрес.",
                });
                if action == Action::Send && let Some(run) = self.active_run() {
                    ui.strong(format!("{} · к отправке {}", run.label, self.ready_to_send()));
                    ui.label(format!("Пауза между письмами: {}–{} с",run.delay,run.delay_max));
                }
                let label = ui.label("Мастер-пароль");
                ui.add(egui::TextEdit::singleline(&mut *self.master).password(true)).labelled_by(label.id);
                if new_vault {
                    ui.label("Рекомендуем длинную уникальную фразу из нескольких слов. Сохраните её в надёжном месте: восстановить её нельзя.");
                    let label = ui.label("Повторите мастер-пароль");
                    ui.add(egui::TextEdit::singleline(&mut *self.confirm_master).password(true)).labelled_by(label.id);
                }
                ui.horizontal(|ui| {
                    let label = if action == Action::Send { "Начать отправку" } else { "Подтвердить" };
                    accept = theme::primary(ui, !self.master.is_empty(), label).clicked();
                    close = ui.button("Отмена").clicked();
                });
            });
            if accept {
                let operation = self.perform(ui.ctx(), action, draft, new_vault);
                self.clear_unlock();
                result = Some(operation);
            } else if close {
                self.clear_unlock();
            }
        }
        if let Some(choices) = &self.choices {
            let mut selected = None;
            let mut close = false;
            egui::Modal::new(egui::Id::new("pick_profile")).show(ui.ctx(), |ui| {
                ui.heading("Сохранённые профили");
                for (id, label) in choices {
                    if ui.button(label).clicked() { selected = Some((id.clone(), label.clone())); }
                }
                close = ui.button("Отмена").clicked();
            });
            if let Some((id, label)) = selected {
                self.confirmed_profile = Some(id.clone());
                draft.profile_id = Some(id);
                draft.profile_label = label;
                close = true;
                result = Some(Ok("Почтовый профиль выбран".into()));
            }
            if close { self.choices = None; }
        }
        if let Some(id) = self.retry_unknown {
            let mut confirm = false;
            let mut close = false;
            egui::Modal::new(egui::Id::new("retry_unknown")).show(ui.ctx(), |ui| {
                ui.heading("Возможна повторная доставка");
                ui.label("Сервер мог уже принять письмо. Возвращайте его в очередь после проверки доставки.");
                ui.horizontal(|ui| {
                    confirm = ui.button("Вернуть в очередь").clicked();
                    close = ui.button("Отмена").clicked();
                });
            });
            if confirm {
                result = Some(self.delivery.retry(id, "unknown").and_then(|_| self.refresh()).map(|_| "Письмо возвращено в очередь".into()));
            }
            if confirm || close { self.retry_unknown = None; }
        }
        result
    }

    fn profile_form(&mut self, ui: &mut egui::Ui, draft: &mut Draft) {
        if !draft.profile_label.is_empty() { ui.label(format!("Выбранный профиль — {}", draft.profile_label)); }
        ui.horizontal(|ui| {
            if ui.add_enabled(self.delivery.vault_path().is_file(),
                egui::Button::new("Войти в сохранённый профиль…")).clicked() {
                self.action = Some(Action::Choose);
            }
            if ui.add_enabled(draft.profile_id.is_some() && self.worker.is_none(),
                egui::Button::new("Забыть профиль…")).clicked() {
                self.action = Some(Action::Forget);
            }
        });
        ui.label("Для создания или обновления профиля заполните параметры SMTP.");
        ui.menu_button("Стандартные настройки SMTP и IMAP", |ui| {
            for (name, smtp, imap, folder) in PROVIDERS {
                if ui.button(name).clicked() {
                    if self.host != smtp || self.imap_host != imap { self.password = Zeroizing::default(); }
                    self.host = smtp.into();
                    self.port = 465;
                    self.starttls = false;
                    self.imap_host = imap.into();
                    self.imap_port = 993;
                    self.imap_folder = folder.into();
                    ui.close_menu();
                }
            }
        });
        egui::Grid::new("smtp_form").show(ui, |ui| {
            input(ui, "SMTP-сервер", &mut self.host);
            ui.label("Порт и защита");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.port).range(1..=65535));
                if ui.selectable_value(&mut self.starttls, false, "TLS").clicked() { self.port = 465; }
                if ui.selectable_value(&mut self.starttls, true, "STARTTLS").clicked() { self.port = 587; }
            });
            ui.end_row();
            input(ui, "Логин", &mut self.login);
            input(ui, "Адрес отправителя", &mut self.sender_address);
            input(ui, "Имя отправителя", &mut self.sender_name);
            let label = ui.label("Пароль приложения");
            ui.add(egui::TextEdit::singleline(&mut *self.password).password(true)).labelled_by(label.id);
            ui.end_row();
        });
        ui.checkbox(&mut self.copy_sent, "Сохранять копию в «Отправленных» через IMAP");
        if self.copy_sent {
            egui::Grid::new("imap_form").show(ui, |ui| {
                input(ui, "IMAP-сервер", &mut self.imap_host);
                ui.label("Порт IMAP TLS");
                ui.add(egui::DragValue::new(&mut self.imap_port).range(1..=65535));
                ui.end_row();
                input(ui, "Имя папки IMAP", &mut self.imap_folder);
            });
        }
        if theme::primary(ui, !self.password.is_empty(), "Сохранить в хранилище…").clicked() {
            self.action = Some(Action::Save);
        }
    }

    #[cfg(test)]
    pub(crate) fn preview_ready_for_snapshot(&self) -> bool { self.pdf_preview.ready_for_snapshot() }

    pub fn active_review_count(&self) -> usize {
        self.entries.iter().filter(|entry|matches!(entry.state.as_str(),"review"|"editing")).count()
    }

    pub fn review_count(&self) -> usize {
        self.delivery.review_files().map(|files| files.len()).unwrap_or_else(|_|
            self.entries.iter().filter(|entry| matches!(entry.state.as_str(), "review" | "editing")).count())
    }

    pub fn review_ui(&mut self, ui: &mut egui::Ui, office: &Office) -> (bool, Option<Result<String>>) {
        let mut go_send = false;
        let mut result = None;
        let editable = self.worker.is_none();
        let total = self.review_count();
        // Header and list have their own bounded UI; the document uses all remaining pixels.
        egui::TopBottomPanel::top("review_header").frame(egui::Frame::new().fill(theme::CANVAS)
            .inner_margin(egui::Margin::symmetric(0, 4))).show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Проверка вложений").size(23.0).strong());
                if total > 0 { ui.label(egui::RichText::new(format!("Осталось {total}")).color(theme::AMBER)); }
                else { ui.label(egui::RichText::new("Проверено").color(theme::GREEN)); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary(ui, total == 0, "К отправке →").clicked() { go_send = true; }
                });
            });
            ui.horizontal_wrapped(|ui| {
                if theme::tab(ui, !self.review_show_ready, "Требуют проверки").clicked() { self.review_show_ready = false; }
                if theme::tab(ui, self.review_show_ready, "Все неотправленные").clicked() { self.review_show_ready = true; }
                ui.separator();
                if ui.add_enabled(editable && total > 0, egui::Button::new("Отметить все PDF проверенными…")).clicked() {
                    match self.delivery.review_files() {
                        Ok(files) => self.approval_selection = Some(files.iter().filter(|file| file.state == "review").map(|file| file.id).collect()),
                        Err(error) => result = Some(Err(error)),
                    }
                }
            });
        });
        let files = match self.delivery.reviewable_files(self.review_show_ready) {
            Ok(files) => files,
            Err(error) => { ui.colored_label(theme::ERROR, format!("Не удалось загрузить список: {error:#}")); return (go_send, Some(Err(error))); }
        };
        if files.is_empty() {
            self.approval_selection = None;
            self.review_selected = None;
            self.pdf_preview.invalidate();
            egui::CentralPanel::default().frame(theme::panel_frame(theme::SURFACE)).show_inside(ui, |ui| {
                ui.centered_and_justified(|ui| ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("Все вложения проверены").size(24.0).strong().color(theme::GREEN));
                    ui.label("Можно отправлять готовые письма или просмотреть любой файл вручную.");
                    if theme::primary(ui, true, "К отправке →").clicked() { go_send = true; }
                    if ui.button("Показать готовые вложения").clicked() { self.review_show_ready = true; }
                }));
            });
            return (go_send, result);
        }
        let query = self.review_query.trim().to_lowercase();
        let visible: Vec<_> = files.iter().filter(|file| query.is_empty()
            || file.pdf.file_name().unwrap_or_default().to_string_lossy().to_lowercase().contains(&query)
            || file.package.to_lowercase().contains(&query)
            || (file.row + 1).to_string() == query).collect();
        if !visible.iter().any(|file| Some(file.id) == self.review_selected) {
            self.review_selected = visible.first().map(|file| file.id);
        }
        let compact = ui.available_width() < 700.0;
        if compact {
            egui::TopBottomPanel::top("review_compact_list").frame(theme::panel_frame(theme::SURFACE)).show_inside(ui, |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.review_query).hint_text("Найти по имени или строке"));
                let selected = visible.iter().find(|f| Some(f.id) == self.review_selected).map(|file| file.pdf.file_name().unwrap_or_default().to_string_lossy().into_owned()).unwrap_or_else(|| "Нет результатов".into());
                egui::ComboBox::from_id_salt("review_compact_selector").width(ui.available_width().max(80.0)).truncate().selected_text(selected).show_ui(ui, |ui| {
                    for file in &visible { ui.selectable_value(&mut self.review_selected, Some(file.id), file.pdf.file_name().unwrap_or_default().to_string_lossy()); }
                });
            });
        } else {
            egui::SidePanel::left("review_list").resizable(true).default_width(296.0)
                .width_range(235.0..=(ui.available_width() * 0.42).max(235.0).min(430.0))
                .frame(theme::panel_frame(theme::SURFACE)).show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Вложения").size(19.0).strong());
                    ui.label(egui::RichText::new(format!("{} / {}", visible.len(), files.len())).small().color(theme::MUTED));
                });
                ui.add(egui::TextEdit::singleline(&mut self.review_query).hint_text("Поиск по имени, пакету, строке").desired_width(f32::INFINITY));
                ui.separator();
                egui::ScrollArea::vertical().id_salt("review_file_list").auto_shrink([false, false]).show(ui, |ui| {
                    if visible.is_empty() { ui.label("Ничего не найдено"); }
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.spacing_mut().button_padding = egui::vec2(4.0, 3.0);
                    ui.spacing_mut().interact_size.y = 20.0;
                    for file in &visible {
                        let label = file.pdf.file_name().unwrap_or_default().to_string_lossy();
                        let state = match file.state.as_str() { "editing" => "Нужно обновить PDF", "review" => "Требует проверки", "pending" => "Готово", _ => "Ошибка отправки" };
                        let selected = Some(file.id) == self.review_selected;
                        let fill = if selected { theme::PEACH } else { theme::SURFACE };
                        egui::Frame::new().fill(fill).corner_radius(7).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                            let response = ui.add_sized([ui.available_width(), 26.0], egui::Button::new(egui::RichText::new(label.as_ref()).strong())
                                .selected(selected).frame(false).truncate());
                            if response.clicked() { self.review_selected = Some(file.id); }
                            response.on_hover_text(label.as_ref());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(format!("Строка {}", file.row + 1)).small().color(theme::MUTED));
                                ui.label(egui::RichText::new(state).small().color(if file.state == "pending" { theme::GREEN } else { theme::AMBER }));
                            });
                        });
                        ui.separator();
                    }
                });
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::DESK)).show_inside(ui, |ui| {
            if let Some(file) = files.iter().find(|file| Some(file.id) == self.review_selected) {
                egui::TopBottomPanel::top("review_details").frame(egui::Frame::new().fill(theme::SURFACE)
                    .stroke(egui::Stroke::new(1.0, theme::LINE)).inner_margin(egui::Margin::symmetric(12, 6))).show_inside(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(file.pdf.file_name().unwrap_or_default().to_string_lossy()).size(18.0).strong()).on_hover_text(&file.package);
                        ui.label(egui::RichText::new(format!("Строка {}", file.row + 1)).small().color(theme::MUTED)).on_hover_text(&file.package);
                    });
                    if !file.detail.is_empty() { ui.colored_label(theme::AMBER, &file.detail); }
                    if file.editing { ui.colored_label(theme::ERROR, "PDF устарел — обновите его перед подтверждением."); }
                    ui.horizontal_wrapped(|ui| {
                        if theme::primary(ui, editable && file.state == "review", "Всё в порядке  →").clicked() {
                            result = Some(self.delivery.approve(file.id).and_then(|_| self.refresh())
                                .map(|_| "PDF проверен. Следующее вложение.".into()));
                        }
                        if ui.add_enabled(editable, egui::Button::new("Исправить DOCX")).clicked() {
                            result = Some(self.edit_attachment(file.id, &file.state, &file.pdf));
                        }
                        if ui.add_enabled(editable, egui::Button::new("Открыть DOCX на ПК")).on_hover_text("Стандартный редактор Windows; отправка блокируется до обновления PDF").clicked() {
                            result = Some(self.edit_external(file.id, &file.state, &file.pdf));
                        }
                        if file.editing && ui.add_enabled(editable, egui::Button::new("Обновить PDF из DOCX")).clicked() {
                            let update = self.delivery.require_review(file.id, &file.state)
                                .and_then(|_| batch::review_pdf(office, &file.pdf.with_extension("docx"), &file.pdf))
                                .and_then(|_| self.delivery.refreshed_attachment(file.id, "editing"))
                                .and_then(|_| self.refresh());
                            self.pdf_preview.invalidate();
                            result = Some(update.map(|_| "PDF обновлён. Проверьте вложение ещё раз.".into()));
                        }
                        if ui.button("Открыть PDF отдельно").clicked() {
                            result = Some(std::process::Command::new("explorer.exe").arg(&file.pdf)
                                .spawn().map(|_| String::new()).map_err(Into::into));
                        }
                    });
                });
                self.pdf_preview.show(ui, &file.pdf);
            } else {
                ui.centered_and_justified(|ui| ui.label("Выберите вложение"));
            }
        });
        if let Some(ids) = &self.approval_selection {
            let count = ids.len();
            let mut accept = false;
            let mut close = false;
            egui::Modal::new(egui::Id::new("approve_all")).show(ui.ctx(), |ui| {
                ui.heading("Подтвердите проверку");
                ui.label(format!("Отметить PDF проверенными и вернуть письма в очередь: {count}."));
                let editing = files.iter().filter(|file| file.editing).count();
                if editing > 0 {
                    ui.label(format!("Файлы, которые ещё нужно обновить после правки DOCX: {editing}."));
                }
                ui.horizontal(|ui| {
                    accept = theme::primary(ui, editable, "Подтвердить проверку").clicked();
                    close = ui.button("Отмена").clicked();
                });
            });
            if accept {
                let approved = self.delivery.approve_files(ids);
                result = Some(approved.and_then(|_| self.refresh()).map(|_| format!("Проверено PDF: {count}.")));
            }
            if accept || close { self.approval_selection = None; }
        }
        (go_send, result)
    }

    fn edit_attachment(&mut self, id: i64, state: &str, pdf: &std::path::Path) -> Result<String> {
        let editor = DocEditor::open(&pdf.with_extension("docx"))?;
        self.editor = Some((id, state.to_owned(), pdf.to_owned(), editor));
        Ok("Правки сохраняются только после подтверждения в редакторе.".into())
    }

    fn edit_external(&mut self, id:i64, state:&str, pdf:&std::path::Path) -> Result<String> {
        // Block sending before the Windows editor can modify the file.
        self.delivery.require_review(id,state)?;
        self.refresh()?;
        crate::office::open_docx(&pdf.with_extension("docx"))?;
        Ok("Сохраните DOCX на компьютере, затем нажмите «Обновить PDF из DOCX» в Проверке.".into())
    }

    pub fn editor_open(&self) -> bool { self.editor.is_some() }

    pub fn editor_screen(&mut self, ctx: &egui::Context, office: &Office) -> Option<Result<String>> {
        let (id, state, pdf, editor) = self.editor.as_mut()?;
        match editor.show(ctx)? {
            EditorAction::Cancel => { self.editor = None; Some(Ok("Редактор закрыт без изменений".into())) }
            EditorAction::Save => {
                if let Err(error) = self.delivery.require_review(*id, state) { editor.set_error(&error); return Some(Err(error)); }
                *state = "editing".into();
                if let Err(error) = editor.save() { return Some(Err(error)); }
                let result = batch::review_pdf(office, &pdf.with_extension("docx"), pdf)
                    .and_then(|_| self.delivery.refreshed_attachment(*id, "editing"));
                self.editor = None;
                self.pdf_preview.invalidate();
                let refresh = self.refresh();
                Some(result.and(refresh).map(|_| "DOCX сохранён, PDF обновлён. Проверьте результат перед отправкой.".into()))
            }
        }
    }

    fn queue(&mut self, ui: &mut egui::Ui) -> Option<Result<String>> {
        let mut result = None;
        let mut refresh = false;
        let mut counts = [0; 6];
        for entry in &self.entries {
            let index = match entry.state.as_str() {
                "pending" => 0, "sending" => 1, "sent" => 2, "failed" => 3, "review" | "editing" => 5, _ => 4,
            };
            counts[index] += 1;
        }
        ui.horizontal_wrapped(|ui| {
            theme::status(ui, &format!("Ожидает · {}", counts[0]), theme::INK, theme::CANVAS);
            if counts[1] > 0 { theme::status(ui, &format!("Отправляется · {}", counts[1]), theme::INK, theme::PEACH); }
            theme::status(ui, &format!("Принято · {}", counts[2]), theme::GREEN, theme::GREEN_BG);
            if counts[3] > 0 { theme::status(ui, &format!("Ошибки · {}", counts[3]), theme::ACCENT, theme::PEACH); }
            if counts[4] > 0 { theme::status(ui, &format!("Требует проверки · {}", counts[4]), theme::AMBER, theme::AMBER_BG); }
            if counts[5] > 0 { theme::status(ui, &format!("Вёрстка на проверке · {}", counts[5]), theme::AMBER, theme::AMBER_BG); }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Открыть папку пакета").clicked() && let Some(run) = self.active_run() {
                result = Some(std::process::Command::new("explorer.exe").arg(&run.folder)
                    .spawn().map(|_| String::new()).map_err(Into::into));
            }
            ui.separator();
            let label = ui.label("Тестовый адрес");
            ui.add(egui::TextEdit::singleline(&mut self.test_address).desired_width(220.0)).labelled_by(label.id);
            let reviewed = self.entries.iter().any(|entry| Some(entry.id) == self.selected && !matches!(entry.state.as_str(), "review" | "editing"));
            if ui.add_enabled(self.worker.is_none() && !self.test_address.trim().is_empty() && reviewed,
                egui::Button::new("Отправить тест…")).clicked() { self.action = Some(Action::Test); }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.queue_query).hint_text("Найти адресата или тему").desired_width(220.0));
            egui::ComboBox::from_id_salt("queue_filter").selected_text(if self.queue_filter.is_empty() { "Все статусы" } else { state_name(&self.queue_filter) }).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.queue_filter, String::new(), "Все статусы");
                for state in ["pending", "sent", "failed", "review", "editing", "unknown"] {
                    ui.selectable_value(&mut self.queue_filter, state.to_owned(), state_name(state));
                }
            });
        });
        let compact = ui.available_width() < 710.0 || !ui.available_height().is_finite();
        let query = self.queue_query.trim().to_lowercase();
        let mut list_panel = |ui: &mut egui::Ui| {
            ui.label(egui::RichText::new("Очередь писем").size(20.0).strong());
            let height = if compact { 315.0 } else { ui.available_height().max(120.0) };
            egui::ScrollArea::vertical().id_salt("queue_entries").auto_shrink([false, false]).max_height(height).show(ui, |ui| {
                for entry in self.entries.iter().filter(|entry| {
                    (self.queue_filter.is_empty() || self.queue_filter == entry.state)
                        && (query.is_empty() || entry.letter.recipients.join(" ").to_lowercase().contains(&query)
                            || entry.letter.subject.to_lowercase().contains(&query)
                            || (entry.letter.row + 1).to_string() == query)
                }) {
                    let picked = Some(entry.id) == self.selected;
                    egui::Frame::new().fill(if picked { theme::PEACH } else { theme::SURFACE })
                        .corner_radius(7).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal_wrapped(|ui| {
                            let label = format!("{} · {}", entry.letter.row + 1, entry.letter.recipients.join(", "));
                            if ui.add(egui::Button::new(egui::RichText::new(label).strong()).frame(false)).clicked() { self.selected = Some(entry.id); }
                            let (fg, bg) = match entry.state.as_str() {
                                "sent" => (theme::GREEN, theme::GREEN_BG), "failed" => (theme::ERROR, theme::ERROR_BG),
                                "unknown" | "review" | "editing" => (theme::AMBER, theme::AMBER_BG), _ => (theme::MUTED, theme::SOFT),
                            };
                            theme::status(ui, state_name(&entry.state), fg, bg);
                        });
                        ui.label(egui::RichText::new(&entry.letter.subject).color(theme::MUTED));
                    });
                    ui.separator();
                }
            });
        };
        if compact { theme::card(ui, |ui| list_panel(ui)); }
        else {
            egui::SidePanel::left("mail_queue_list").resizable(true).default_width((ui.available_width() * 0.53).max(340.0)).width_range(300.0..=(ui.available_width() * 0.69).max(300.0))
                .frame(theme::panel_frame(theme::SURFACE)).show_inside(ui, |ui| list_panel(ui));
        }
        let mut detail_panel = |ui: &mut egui::Ui| {
            ui.label(egui::RichText::new("Выбранное письмо").size(18.0).strong());
        if let Some(entry) = self.entries.iter().find(|entry| Some(entry.id) == self.selected).cloned() {
            ui.separator();
            ui.label(egui::RichText::new("Кому").small().color(theme::MUTED));
            ui.label(entry.letter.recipients.join(", "));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Тема").small().color(theme::MUTED));
            ui.strong(&entry.letter.subject);
            ui.separator();
            ui.label(&entry.letter.body);
            ui.separator();
            ui.label(egui::RichText::new(&entry.file).color(theme::MUTED));
            if ui.button("Открыть вложение").clicked() && let Some(run) = self.active_run() {
                result = Some(std::process::Command::new("explorer.exe").arg(run.folder.join(&entry.file))
                    .spawn().map(|_| String::new()).map_err(Into::into));
            }
            if !entry.detail.is_empty() { ui.label(&entry.detail); }
            if self.worker.is_none() && matches!(entry.state.as_str(), "pending" | "failed")
                && let Some(run) = self.active_run().cloned() {
                let pdf = run.folder.join(&entry.file);
                if ui.button("Редактировать DOCX…").clicked() {
                    result = Some(self.edit_attachment(entry.id, &entry.state, &pdf));
                }
                if ui.button("Открыть DOCX на ПК").clicked() {
                    result = Some(self.edit_external(entry.id, &entry.state, &pdf));
                }
            }
            if self.worker.is_none() && entry.state == "failed" && ui.button("Вернуть в очередь").clicked() {
                let action = self.delivery.retry(entry.id, "failed");
                refresh = action.is_ok();
                result = Some(action.map(|_| "Письмо возвращено в очередь".into()));
            }
            if self.worker.is_none() && entry.state == "unknown" {
                ui.horizontal(|ui| {
                    if ui.button("Отметить как принятое").clicked() {
                        let action = self.delivery.mark_unknown_sent(entry.id);
                        refresh = action.is_ok();
                        result = Some(action.map(|_| "Статус обновлён".into()));
                    }
                    if ui.button("Повторить отправку…").clicked() { self.retry_unknown = Some(entry.id); }
                });
            }
        }
        };
        if compact { theme::card(ui, |ui| detail_panel(ui)); }
        else {
            egui::CentralPanel::default().frame(theme::panel_frame(theme::SURFACE)).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("letter_detail").auto_shrink([false, false]).show(ui, |ui| detail_panel(ui));
            });
        }
        if refresh && let Err(error) = self.refresh() { result = Some(Err(error)); }
        result
    }

    fn active_run(&self) -> Option<&Run> {
        self.runs.iter().find(|run| Some(&run.id) == self.active.as_ref())
    }

    fn ready_to_send(&self) -> usize {
        self.entries.iter().filter(|entry| entry.state == "pending").count()
    }

    fn clear_unlock(&mut self) {
        self.master = Zeroizing::default();
        self.confirm_master = Zeroizing::default();
        self.action = None;
    }

    fn perform(&mut self, ctx: &egui::Context, action: Action, draft: &mut Draft, new_vault: bool) -> Result<String> {
        let vault_file = self.delivery.vault_path();
        let mut profiles = if new_vault {
            ensure!(*self.master == *self.confirm_master, "Мастер-пароли не совпадают");
            vault::Profiles::new()
        } else {
            vault::read(&vault_file, &self.master)?
        };
        if action == Action::Choose {
            ensure!(!profiles.is_empty(), "В хранилище нет почтовых профилей");
            self.choices = Some(profiles.iter().map(|(id, profile)| {
                (id.clone(), format!("{} · {}:{}", profile.sender_address, profile.host, profile.port))
            }).collect());
            return Ok(String::new());
        }
        if action == Action::Forget {
            let id = draft.profile_id.as_ref().context("Выберите почтовый профиль")?;
            profiles.remove(id).context("Профиль отсутствует в локальном хранилище")?;
            vault::write(&vault_file, &self.master, &profiles)?;
            self.confirmed_profile = None;
            draft.profile_id = None;
            draft.profile_label.clear();
            return Ok("Профиль удалён из хранилища".into());
        }
        if action == Action::Save {
            let profile = Profile {
                host: self.host.trim().to_ascii_lowercase(), port: self.port, starttls: self.starttls,
                login: self.login.trim().to_owned(), sender_address: self.sender_address.trim().to_owned(),
                sender_name: self.sender_name.trim().to_owned(), password: std::mem::take(&mut self.password),
                sent_copy: self.copy_sent.then(|| vault::SentCopy { host: self.imap_host.trim().to_ascii_lowercase(),
                    port: self.imap_port, folder: self.imap_folder.trim().to_owned() }),
            };
            mail::validate(&profile)?;
            let same = profiles.iter().find(|(_, prior)| prior.host == profile.host && prior.port == profile.port
                && prior.starttls == profile.starttls && prior.login == profile.login
                && prior.sender_address == profile.sender_address).map(|(id, _)| id.clone());
            let id = same.unwrap_or_else(vault::identifier);
            let label = format!("{} · {}", profile.sender_address, profile.host);
            profiles.insert(id.clone(), profile);
            vault::write(&vault_file, &self.master, &profiles)?;
            self.confirmed_profile = Some(id.clone());
            draft.profile_id = Some(id);
            draft.profile_label = label;
            return Ok("Почтовый профиль сохранён".into());
        }
        let run = self.active_run().context("Выберите пакет")?.clone();
        let profile = profiles.remove(&run.profile).context("Почтовый профиль пакета отсутствует в локальном хранилище")?;
        let root = self.delivery.root.clone();
        let test = if action == Action::Test {
            let selected = self.entries.iter().find(|entry| Some(entry.id) == self.selected).context("Выберите письмо")?;
            ensure!(!matches!(selected.state.as_str(), "review" | "editing"), "Сначала проверьте вложение");
            let address = self.test_address.trim().to_owned();
            address.parse::<lettre::Address>().context("Проверьте тестовый адрес")?;
            Some((selected.letter.clone(), address, run.folder.join(&selected.file)))
        } else { None };
        let stop = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&stop);
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        self.worker = Some((stop, receive));
        std::thread::spawn(move || {
            let result = if let Some((letter, address, file)) = test {
                mail::test(profile, letter, address, &file)
            } else {
                mail::send_run(&root, &run, profile, &signal, || ctx.request_repaint())
                    .map(|_| "Текущая обработка завершена. Итог по каждому письму указан в очереди".into())
            };
            let _ = send.send(result);
            ctx.request_repaint();
        });
        Ok("Почтовая операция запущена".into())
    }
}

fn input(ui: &mut egui::Ui, label: &str, value: &mut String) {
    let label = ui.label(label);
    ui.text_edit_singleline(value).labelled_by(label.id);
    ui.end_row();
}

/// Keep the timing visible independently of the collapsed address/message editor.
pub(crate) fn draft_delay_controls(ui:&mut egui::Ui,draft:&mut Draft) {
    let (mut min,mut max)=draft.delay_bounds();
    if delay_controls(ui,&mut min,&mut max) {
        draft.delay=min;
        draft.delay_max=Some(max);
    }
}

fn delay_controls(ui:&mut egui::Ui,min:&mut u16,max:&mut u16)->bool {
    let old=(*min,*max);
    ui.horizontal_wrapped(|ui| {
        ui.strong("Пауза между письмами");
        let from=ui.label("От");
        let lower=ui.add(egui::DragValue::new(min).range(0..=3600).speed(1.0)).labelled_by(from.id)
            .on_hover_text("Минимальная пауза, секунды");
        lower.widget_info(|| { let mut info=egui::WidgetInfo::drag_value(ui.is_enabled(),f64::from(*min)); info.label=Some("Минимальная пауза, секунды".into()); info });
        *max=(*max).clamp(*min,3600);
        let to=ui.label("до");
        let upper=ui.add(egui::DragValue::new(max).range(*min..=3600).speed(1.0)).labelled_by(to.id)
            .on_hover_text("Максимальная пауза, секунды");
        upper.widget_info(|| { let mut info=egui::WidgetInfo::drag_value(ui.is_enabled(),f64::from(*max)); info.label=Some("Максимальная пауза, секунды".into()); info });
        ui.label("сек.");
    });
    old!=(*min,*max)
}

fn draft_form(ui: &mut egui::Ui, draft: &mut Draft, headers: &[String], signature: &mut String) -> bool {
    if headers.is_empty() { ui.label("Откройте XLSX, чтобы выбрать столбцы."); }
    ui.label("Столбцы с адресами");
    ui.horizontal_wrapped(|ui| {
        for (index, label) in headers.iter().enumerate() {
            let mut enabled = draft.recipients.contains(&index);
            if ui.checkbox(&mut enabled, label).changed() {
                if enabled { draft.recipients.insert(index); } else { draft.recipients.remove(&index); }
            }
        }
    });
    let topic = ui.label("Тема");
    ui.add(egui::TextEdit::singleline(&mut draft.subject).desired_width(ui.available_width())).labelled_by(topic.id);
    let text = ui.label("Текст");
    ui.add(egui::TextEdit::multiline(&mut draft.body).desired_width(ui.available_width()).desired_rows(5)).labelled_by(text.id);
    for tag in crate::office::tags(&format!("{}\n{}", draft.subject, draft.body)) {
        let current = draft.fields.get(&tag).and_then(|index| headers.get(*index));
        ui.horizontal(|ui| {
            ui.label(&tag);
            egui::ComboBox::from_id_salt(("mail_binding", &tag)).selected_text(current.map(String::as_str).unwrap_or("Выберите столбец"))
                .show_ui(ui, |ui| {
                    for (index, label) in headers.iter().enumerate() {
                        if ui.selectable_label(current == Some(label), label).clicked() {
                            draft.fields.insert(tag.clone(), index);
                        }
                    }
                });
        });
    }
    ui.menu_button("Добавить поле в тему или текст", |ui| {
        for (index, header) in headers.iter().enumerate() {
            let text = header.rsplit_once(" (").map(|(name, _)| name).unwrap_or(header);
            let label: String = text.chars().filter(|ch| !matches!(ch, '{' | '}') && !ch.is_control()).take(60).collect();
            let tag = format!("{{{{{} {}}}}}", label.trim(), index + 1);
            ui.menu_button(header, |ui| {
                for (title, target) in [("В тему", &mut draft.subject), ("В текст", &mut draft.body)] {
                    if ui.button(title).clicked() {
                        target.push_str(&tag);
                        draft.fields.insert(tag.clone(), index);
                        ui.close_menu();
                    }
                }
            });
        }
    });
    let label = ui.label("Подпись письма");
    ui.add(egui::TextEdit::multiline(signature).desired_width(ui.available_width())
        .desired_rows(3).hint_text("Имя, должность и контакты")).labelled_by(label.id);
    let save_signature = ui.button("Сохранить подпись на этом ПК").clicked();
    save_signature
}

fn state_name(state: &str) -> &'static str {
    match state {
        "pending" => "Ожидает", "sending" => "Отправляется", "sent" => "Принято сервером",
        "failed" => "Ошибка", "review" => "Проверьте PDF", "editing" => "Обновите PDF",
        _ => "Результат неизвестен",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creating_a_vault_allows_a_short_master_password() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let delivery = Delivery::open_at(directory.path().to_owned())?;
        let mut screen = Screen::with_delivery(delivery)?;
        screen.host = "smtp.example.test".into();
        screen.login = "sender@example.test".into();
        screen.sender_address = screen.login.clone();
        screen.password = Zeroizing::new("example-only".into());
        screen.master = Zeroizing::new("x".into());
        screen.confirm_master = Zeroizing::new("x".into());
        let mut draft = Draft::default();
        screen.perform(&egui::Context::default(), Action::Save, &mut draft, true)?;
        let profiles = vault::read(&screen.delivery.vault_path(), "x")?;
        assert!(profiles.contains_key(draft.profile_id.as_deref().context("Нет профиля")?));
        Ok(())
    }
}
