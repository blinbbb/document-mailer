use crate::{batch, office, vault::{self, Profile}};
use anyhow::{Context, Result, anyhow, ensure};
use lettre::{
    Address, Message, SmtpTransport, Transport,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
    transport::smtp::{authentication::Credentials, client::{Tls, TlsParameters}},
};
use regex::Regex;
use rand::Rng;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet}, fs::{self, File, OpenOptions}, path::{Path, PathBuf},
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Draft {
    pub profile_id: Option<String>,
    pub profile_label: String,
    pub recipients: BTreeSet<usize>,
    pub subject: String,
    pub body: String,
    pub fields: BTreeMap<String, usize>,
    pub delay: u16,
    #[serde(default)]
    pub delay_max: Option<u16>,
}

#[derive(Clone)]
pub struct Letter {
    pub row: usize,
    pub recipients: Vec<String>,
    pub subject: String,
    pub body: String,
}

impl Draft {
    pub fn delay_bounds(&self) -> (u16, u16) {
        let min = self.delay.min(3600);
        (min, self.delay_max.unwrap_or(min.saturating_add(10)).clamp(min, 3600))
    }

    pub fn render(&self, index: usize, row: &[String], signature: &str) -> Result<Option<Letter>> {
        let mut recipients = Vec::new();
        let mut visited = BTreeSet::new();
        for column in &self.recipients {
            for value in batch::cell(row, *column).split([',', ';', '\r', '\n']).map(str::trim).filter(|s| !s.is_empty()) {
                value.parse::<Address>().map_err(|_| anyhow!("Некорректный адрес в {}", office::address(index, *column)))?;
                if visited.insert(value.to_ascii_lowercase()) {
                    recipients.push(value.to_owned());
                }
            }
        }
        if recipients.is_empty() {
            return Ok(None);
        }
        let subject = self.replace_fields(&self.subject, row)?;
        ensure!(!subject.trim().is_empty(), "Заполните тему письма");
        ensure!(!subject.contains(['\r', '\n']), "Тема письма должна занимать одну строку");
        let mut body = self.replace_fields(&self.body, row)?;
        let signature = signature.trim();
        if !signature.is_empty() {
            if !body.trim().is_empty() { body.push_str("\n\n"); }
            body.push_str("-- \n");
            body.push_str(signature);
        }
        Ok(Some(Letter { row: index, recipients, subject, body }))
    }

    fn replace_fields(&self, text: &str, row: &[String]) -> Result<String> {
        let pattern = Regex::new(r"\{\{[^{}\r\n]+\}\}").expect("fixed placeholder pattern");
        let mut result = String::new();
        let mut previous = 0;
        for item in pattern.find_iter(text) {
            let column = self.fields.get(item.as_str()).with_context(|| format!("Привяжите поле {}", item.as_str()))?;
            result.push_str(&text[previous..item.start()]);
            result.push_str(batch::cell(row, *column));
            previous = item.end();
        }
        result.push_str(&text[previous..]);
        Ok(result)
    }
}

pub struct Delivery {
    pub root: PathBuf,
    _lock: File,
}

#[derive(Clone)]
pub struct Run {
    pub id: String,
    pub profile: String,
    pub folder: PathBuf,
    pub delay: u16,
    pub delay_max: u16,
    pub label: String,
}

#[derive(Clone)]
pub struct Entry {
    pub id: i64,
    pub letter: Letter,
    pub file: String,
    pub state: String,
    pub detail: String,
    pub message_id: String,
}

pub struct ReviewFile {
    pub id: i64,
    pub package: String,
    pub row: usize,
    pub pdf: PathBuf,
    pub detail: String,
    pub editing: bool,
    pub state: String,
}

impl Delivery {
    pub fn open() -> Result<Self> {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Папка пользователя Windows недоступна")?)
            .join("DocumentMailer");
        Self::open_at(root)
    }

    pub(crate) fn open_at(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let lock = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(root.join("app.lock"))?;
        lock.try_lock().map_err(|_| anyhow!("Приложение уже открыто в этой учётной записи Windows"))?;
        let db = connect(&root)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY, profile TEXT NOT NULL, folder TEXT NOT NULL,
                delay INTEGER NOT NULL, delay_max INTEGER, label TEXT NOT NULL,
                created TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now'))
             );
             CREATE TABLE IF NOT EXISTS jobs (
                id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id),
                row_number INTEGER NOT NULL, recipients TEXT NOT NULL, subject TEXT NOT NULL,
                body TEXT NOT NULL, file TEXT NOT NULL, message_id TEXT NOT NULL,
                state TEXT NOT NULL DEFAULT 'pending', detail TEXT NOT NULL DEFAULT '',
                changed TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now'))
             );
             CREATE INDEX IF NOT EXISTS jobs_run ON jobs (run_id, id);
             UPDATE jobs SET state='unknown', detail='Приложение закрылось во время отправки'
             WHERE state='sending';",
        )?;
        let has_delay_max = db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('runs') WHERE name='delay_max')",
            [], |row| row.get::<_, bool>(0))?;
        if !has_delay_max { db.execute("ALTER TABLE runs ADD COLUMN delay_max INTEGER", [])?; }
        Ok(Self { root, _lock: lock })
    }

    pub fn vault_path(&self) -> PathBuf { self.root.join("vault.enc") }

    pub fn runs(&self) -> Result<Vec<Run>> {
        let db = connect(&self.root)?;
        let mut query = db.prepare("SELECT id, profile, folder, delay, coalesce(delay_max, min(delay+10,3600)), label FROM runs ORDER BY created DESC")?;
        let rows = query.query_map([], |row| Ok(Run {
            id: row.get(0)?, profile: row.get(1)?, folder: PathBuf::from(row.get::<_, String>(2)?),
            delay: row.get(3)?, delay_max: row.get(4)?, label: row.get(5)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Update one existing batch, without changing recipients, message states or attachments.
    pub fn set_run_delay(&self, run: &str, min: u16, max: u16) -> Result<()> {
        ensure!(min <= max && max <= 3600, "Пауза должна быть от 0 до 3600 секунд");
        let db=connect(&self.root)?;
        ensure!(db.execute("UPDATE runs SET delay=?1, delay_max=?2 WHERE id=?3",
            params![min,max,run])? == 1, "Пакет не найден");
        Ok(())
    }

    pub fn entries(&self, run: &str) -> Result<Vec<Entry>> { entries(&self.root, run, false) }

    pub fn review_files(&self) -> Result<Vec<ReviewFile>> { self.reviewable_files(false) }

    pub fn reviewable_files(&self, include_ready: bool) -> Result<Vec<ReviewFile>> {
        let db = connect(&self.root)?;
        let mut query = db.prepare("SELECT j.id, r.label, j.row_number, r.folder, j.file, j.detail, j.state
            FROM jobs j JOIN runs r ON r.id=j.run_id
            WHERE j.state IN ('review', 'editing') OR (?1 AND j.state IN ('pending', 'failed'))
            ORDER BY CASE WHEN j.state IN ('review','editing') THEN 0 ELSE 1 END, r.created DESC, r.id, j.row_number, j.id")?;
        let files = query.query_map([include_ready], |row| Ok(ReviewFile {
            id: row.get(0)?, package: row.get(1)?, row: row.get::<_, u32>(2)? as usize,
            pdf: PathBuf::from(row.get::<_, String>(3)?).join(row.get::<_, String>(4)?),
            detail: row.get(5)?, editing: row.get::<_, String>(6)? == "editing", state: row.get(6)?,
        }))?;
        Ok(files.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_unknown_sent(&self, id: i64) -> Result<()> {
        update(&self.root, id, "unknown", "sent", "Подтверждено вручную")
    }

    pub fn retry(&self, id: i64, old: &str) -> Result<()> {
        ensure!(matches!(old, "failed" | "unknown"), "Письмо недоступно для повтора");
        update(&self.root, id, old, "pending", "")
    }

    pub fn require_review(&self, id: i64, old: &str) -> Result<()> {
        ensure!(matches!(old, "pending" | "failed" | "review" | "editing"), "Это письмо уже нельзя редактировать");
        if old == "editing" { return Ok(()); }
        update(&self.root, id, old, "editing", "Сохраните DOCX в редакторе, затем обновите PDF.")
    }

    pub fn refreshed_attachment(&self, id: i64, old: &str) -> Result<()> {
        ensure!(matches!(old, "review" | "editing"), "Вложение недоступно для обновления");
        update(&self.root, id, old, "review", "PDF обновлён. Откройте его и подтвердите проверку.")
    }

    pub fn approve(&self, id: i64) -> Result<()> {
        self.approve_files(&[id])
    }

    pub fn approve_files(&self, ids: &[i64]) -> Result<()> {
        let mut db = connect(&self.root)?;
        let transaction = db.transaction()?;
        {
            let mut approve = transaction.prepare("UPDATE jobs SET state='pending', detail='Вложение проверено вручную',
                changed=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?1 AND state='review'")?;
            for id in ids {
                ensure!(approve.execute([id])? == 1, "Статус файла изменился. Проверьте обновлённый список.");
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

fn connect(root: &Path) -> Result<Connection> {
    let db = Connection::open(root.join("queue.sqlite3"))?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(db)
}

pub fn stage(root: &Path, run: &Run, letters: &[(Letter, String, Option<String>)]) -> Result<()> {
    ensure!(!letters.is_empty(), "В пакете нет писем");
    let mut db = connect(root)?;
    let transaction = db.transaction()?;
    transaction.execute("INSERT INTO runs(id,profile,folder,delay,delay_max,label) VALUES (?1,?2,?3,?4,?5,?6)",
        params![run.id, run.profile, run.folder.to_str().context("Недопустимый путь к пакету")?, run.delay, run.delay_max, run.label])?;
    for (letter, file, warning) in letters {
        let (state, detail) = warning.as_deref().map_or(("pending", ""), |note| ("review", note));
        transaction.execute("INSERT INTO jobs(run_id,row_number,recipients,subject,body,file,message_id,state,detail)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)", params![run.id, u32::try_from(letter.row)?,
                serde_json::to_string(&letter.recipients)?, letter.subject, letter.body, file,
                format!("<{}@document-mailer.invalid>", vault::identifier()), state, detail])?;
    }
    transaction.commit()?;
    Ok(())
}

fn entries(root: &Path, run: &str, only_pending: bool) -> Result<Vec<Entry>> {
    let db = connect(root)?;
    let mut query = db.prepare("SELECT id,row_number,recipients,subject,body,file,state,detail,message_id FROM jobs
        WHERE run_id=?1 AND (NOT ?2 OR state='pending') ORDER BY id")?;
    let rows = query.query_map(params![run, only_pending], |row| Ok((
        row.get::<_, i64>(0)?, row.get::<_, u32>(1)?, row.get::<_, String>(2)?,
        row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
        row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?,
    )))?;
    rows.map(|row| {
        let (id, index, addresses, subject, body, file, state, detail, message_id) = row?;
        Ok(Entry { id, letter: Letter { row: index as usize, recipients: serde_json::from_str(&addresses)?, subject, body },
            file, state, detail, message_id })
    }).collect()
}

fn update(root: &Path, id: i64, prior: &str, state: &str, detail: &str) -> Result<()> {
    let affected = connect(root)?.execute("UPDATE jobs SET state=?1, detail=?2,
        changed=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?3 AND state=?4", params![state, detail, id, prior])?;
    ensure!(affected == 1, "Статус письма изменился. Обновите список");
    Ok(())
}

pub fn validate(profile: &Profile) -> Result<()> {
    ensure!(valid_host(&profile.host), "Укажите имя SMTP-сервера");
    ensure!(profile.port > 0 && !profile.login.trim().is_empty(), "Укажите SMTP-порт и логин");
    ensure!(!profile.password.is_empty(), "Введите пароль приложения");
    if let Some(copy) = &profile.sent_copy {
        ensure!(valid_host(&copy.host) && copy.port > 0, "Проверьте IMAP-сервер и порт");
        ensure!(!copy.folder.trim().is_empty() && copy.folder.is_ascii() && !copy.folder.chars().any(char::is_control),
            "Укажите имя папки IMAP латиницей, например Sent. Для локализованных имён используйте имя папки в формате IMAP");
    }
    sender(profile)?;
    Ok(())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.len() <= 253 && host.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.'))
}

fn sender(profile: &Profile) -> Result<Mailbox> {
    ensure!(!profile.sender_name.contains(['\r', '\n']), "Имя отправителя должно занимать одну строку");
    let address = profile.sender_address.parse::<Address>().context("Проверьте адрес отправителя")?;
    let name = (!profile.sender_name.trim().is_empty()).then(|| profile.sender_name.clone());
    Ok(Mailbox::new(name, address))
}

fn connect_smtp(profile: &Profile) -> Result<SmtpTransport> {
    validate(profile)?;
    let tls = TlsParameters::new(profile.host.clone()).context("Не удалось настроить TLS")?;
    let mode = if profile.starttls { Tls::Required(tls) } else { Tls::Wrapper(tls) };
    Ok(SmtpTransport::builder_dangerous(&profile.host).port(profile.port).tls(mode)
        .timeout(Some(Duration::from_secs(25)))
        .credentials(Credentials::new(profile.login.clone(), profile.password.to_string())).build())
}

fn message(profile: &Profile, letter: &Letter, file: &Path, id: String) -> Result<Message> {
    let mut builder = Message::builder().from(sender(profile)?).subject(&letter.subject).message_id(Some(id));
    for address in &letter.recipients {
        builder = builder.to(Mailbox::new(None, address.parse()?));
    }
    ensure!(!letter.recipients.is_empty(), "В письме нет адресатов");
    let filename = file.file_name().and_then(|name| name.to_str()).context("У PDF нет имени файла")?;
    let bytes = fs::read(file).context("PDF недоступен")?;
    ensure!(bytes.starts_with(b"%PDF-"), "Вложение не является PDF");
    let attachment = Attachment::new(filename.to_owned()).body(bytes, ContentType::parse("application/pdf")?);
    Ok(builder.multipart(MultiPart::mixed().singlepart(SinglePart::plain(letter.body.clone())).singlepart(attachment))?)
}

pub fn test(profile: Profile, mut letter: Letter, address: String, file: &Path) -> Result<String> {
    letter.recipients = vec![address];
    let msg = message(&profile, &letter, file, format!("<{}@document-mailer.invalid>", vault::identifier()))?;
    connect_smtp(&profile)?.send(&msg).map_err(|error| anyhow!("{}", smtp_error(&error).1))?;
    Ok(sent_detail(&profile, &msg).into())
}

pub fn send_run(root: &Path, run: &Run, profile: Profile, stop: &AtomicBool, refresh: impl Fn()) -> Result<()> {
    let smtp = connect_smtp(&profile)?;
    send_with(root, run, &profile, stop, refresh, &smtp)
}

fn send_with(root: &Path, run: &Run, profile: &Profile, stop: &AtomicBool, refresh: impl Fn(), smtp: &SmtpTransport) -> Result<()> {
    let jobs = entries(root, &run.id, true)?;
    for (index, job) in jobs.iter().enumerate() {
        if stop.load(Ordering::Acquire) { break; }
        let path = Path::new(&job.file);
        ensure!(path.file_name().and_then(|name| name.to_str()) == Some(job.file.as_str()), "Недопустимое имя вложения");
        let msg = match message(profile, &job.letter, &run.folder.join(path), job.message_id.clone()) {
            Ok(message) => message,
            Err(_) => {
                update(root, job.id, "pending", "failed", "Не удалось сформировать письмо или прочитать PDF")?;
                refresh();
                continue;
            }
        };
        update(root, job.id, "pending", "sending", "")?;
        refresh();
        let (state, detail) = match smtp.send(&msg) {
            Ok(_) => ("sent", "Принято сервером"),
            Err(error) => smtp_error(&error),
        };
        update(root, job.id, "sending", state, detail)?;
        refresh();
        if state == "sent" && profile.sent_copy.is_some() {
            update(root, job.id, "sent", "sent", sent_detail(profile, &msg))?;
            refresh();
        }
        // Pause the batch on server errors, including account or TLS failures.
        if state != "sent" { break; }
        if index + 1 < jobs.len() {
            let deadline = Instant::now() + random_pause(run.delay, run.delay_max);
            while !stop.load(Ordering::Acquire) && let Some(left) = deadline.checked_duration_since(Instant::now()) {
                std::thread::sleep(left.min(Duration::from_millis(100)));
            }
        }
    }
    Ok(())
}

fn random_pause(min: u16, max: u16) -> Duration {
    Duration::from_secs(u64::from(rand::thread_rng().gen_range(min..=max.max(min))))
}

fn sent_detail(profile: &Profile, message: &Message) -> &'static str {
    match &profile.sent_copy {
        None => "Принято сервером",
        Some(config) if append_sent(profile, config, message).is_ok() => "Принято сервером. Копия сохранена в IMAP",
        Some(_) => "Принято сервером. IMAP не подтвердил сохранение копии",
    }
}

fn append_sent(profile: &Profile, config: &vault::SentCopy, message: &Message) -> Result<()> {
    let timeout = Duration::from_secs(12);
    let socket = (config.host.as_str(), config.port).to_socket_addrs()?
        .find_map(|address| TcpStream::connect_timeout(&address, timeout).ok())
        .context("Не удалось подключиться к IMAP")?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    let tls = native_tls::TlsConnector::new()?.connect(&config.host, socket)?;
    let mut client = imap::Client::new(tls);
    client.read_greeting()?;
    let mut session = client.login(&profile.login, profile.password.as_str())
        .map_err(|_| anyhow!("IMAP отклонил вход"))?;
    session.append_with_flags(&config.folder, message.formatted(), &[imap::types::Flag::Seen])?;
    let _ = session.logout();
    Ok(())
}

fn smtp_error(error: &lettre::transport::smtp::Error) -> (&'static str, &'static str) {
    if error.is_permanent() || error.is_transient() {
        ("failed", "SMTP-сервер отклонил запрос. Проверьте настройки и адресатов")
    } else {
        ("unknown", "SMTP-подтверждение потеряно. Проверьте доставку перед повтором")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead, BufReader, Write}, net::TcpListener};
    use zeroize::Zeroizing;

    fn local_server(reply: Option<&'static str>) -> Result<(SmtpTransport, std::thread::JoinHandle<Result<String>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let worker = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error).context("Тестовый SMTP-сервер не получил соединение"),
                }
            };
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(socket.try_clone()?);
            socket.write_all(b"220 localhost SMTP\r\n")?;
            let mut message = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 { break; }
                if line.starts_with("EHLO") || line.starts_with("MAIL FROM:") || line.starts_with("RCPT TO:") {
                    socket.write_all(b"250 OK\r\n")?;
                } else if line == "DATA\r\n" {
                    socket.write_all(b"354 Continue\r\n")?;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line)? == 0 || line == ".\r\n" { break; }
                        message.push_str(&line);
                    }
                    if let Some(reply) = reply { socket.write_all(reply.as_bytes())?; } else { break; }
                } else if line == "QUIT\r\n" {
                    socket.write_all(b"221 Bye\r\n")?;
                    break;
                }
            }
            Ok(message)
        });
        let transport = SmtpTransport::builder_dangerous("127.0.0.1").port(port)
            .timeout(Some(Duration::from_secs(5))).build();
        Ok((transport, worker))
    }

    #[test]
    fn run_delay_change_is_persisted_for_only_the_selected_batch() -> Result<()> {
        let dir=tempfile::tempdir()?;
        let delivery=Delivery::open_at(dir.path().to_owned())?;
        let letter=Letter{row:1,recipients:vec!["example@example.test".into()],subject:"Test".into(),body:String::new()};
        for id in ["first","second"] {
            stage(&delivery.root,&Run{id:id.into(),profile:"test".into(),folder:dir.path().to_owned(),
                delay:12,delay_max:22,label:id.into()},&[(letter.clone(),"sample.pdf".into(),None)])?;
        }
        let entry=delivery.entries("first")?[0].clone();
        delivery.set_run_delay("first",7,11)?;
        let runs=delivery.runs()?;
        let first=runs.iter().find(|r|r.id=="first").unwrap();
        let second=runs.iter().find(|r|r.id=="second").unwrap();
        assert_eq!((first.delay,first.delay_max),(7,11));
        assert_eq!((second.delay,second.delay_max),(12,22));
        assert!(delivery.set_run_delay("first",12,5).is_err());
        assert!(delivery.set_run_delay("not-found",1,2).is_err());
        let again=delivery.entries("first")?[0].clone();
        assert_eq!((again.id,again.state,again.message_id),(entry.id,entry.state,entry.message_id));
        Ok(())
    }

    #[test]
    fn smtp_results_are_persisted_and_unknown_deliveries_are_not_retried() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let delivery = Delivery::open_at(root.to_owned())?;
        fs::write(root.join("test.pdf"), b"%PDF-1.4\n%%EOF")?;
        let profile = Profile {
            host: "localhost".into(), login: "test".into(), port: 465, starttls: false,
            sender_address: "sender@example.test".into(), sender_name: "Test Sender".into(),
            password: Zeroizing::new("fixture-only".into()), sent_copy: None,
        };
        let mut draft = Draft::default();
        draft.recipients.insert(0);
        draft.fields.insert("{{Name}}".into(), 1);
        draft.subject = "Hello {{Name}}".into();
        draft.body = "Attached for {{Name}}".into();
        let letter = draft.render(1, &["receiver@example.test;receiver@example.test".into(), "Recipient".into()], "Отдел конкурса")?.unwrap();
        assert_eq!(letter.recipients.len(), 1);
        assert_eq!(letter.subject, "Hello Recipient");
        assert!(letter.body.ends_with("\n\n-- \nОтдел конкурса"));
        for (reply, state) in [(Some("250 Stored\r\n"), "sent"), (Some("550 Rejected\r\n"), "failed"), (None, "unknown")] {
            let run = Run { id: vault::identifier(), profile: "test".into(), delay: 0, delay_max: 0, folder: root.to_owned(), label: state.into() };
            stage(root, &run, &[(letter.clone(), "test.pdf".into(), None)])?;
            let (smtp, server) = local_server(reply)?;
            send_with(root, &run, &profile, &AtomicBool::new(false), || {}, &smtp)?;
            let raw = server.join().map_err(|_| anyhow!("Тестовый SMTP-сервер остановлен"))??;
            assert!(raw.contains("Hello Recipient"));
            assert!(raw.contains("application/pdf"));
            assert!(entries(root, &run.id, true)?.is_empty());
            assert_eq!(delivery.entries(&run.id)?[0].state, state);
        }
        let run = delivery.runs()?.remove(0);
        let id = delivery.entries(&run.id)?[0].id;
        if delivery.entries(&run.id)?[0].state == "unknown" {
            delivery.mark_unknown_sent(id)?;
            assert_eq!(delivery.entries(&run.id)?[0].state, "sent");
        }
        Ok(())
    }

    #[test]
    fn interrupted_sends_are_marked_unknown_on_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().to_owned();
        let delivery = Delivery::open_at(root.clone())?;
        let run = Run { id: "interrupted".into(), profile: "test".into(), delay: 0, delay_max: 0, folder: root.clone(), label: "Test".into() };
        let letter = Letter { row: 1, recipients: vec!["receiver@example.test".into()], subject: "Test".into(), body: String::new() };
        stage(&root, &run, &[(letter, "test.pdf".into(), None)])?;
        let id = delivery.entries(&run.id)?[0].id;
        update(&root, id, "pending", "sending", "")?;
        drop(delivery);
        let reopened = Delivery::open_at(root)?;
        assert_eq!(reopened.entries(&run.id)?[0].state, "unknown");
        Ok(())
    }

    #[test]
    fn attachments_under_review_are_excluded_until_the_pdf_is_rebuilt_and_approved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let delivery = Delivery::open_at(root.to_owned())?;
        let run = Run { id: "layout-warning".into(), profile: "test".into(), delay: 12, delay_max: 22,
            folder: root.to_owned(), label: "Test layout".into() };
        let letter = Letter { row: 1, recipients: vec!["receiver@example.test".into()],
            subject: "Test".into(), body: String::new() };
        stage(root, &run, &[(letter, "test.pdf".into(), Some("Additional line".into()))])?;
        assert!(entries(root, &run.id, true)?.is_empty());
        let id = delivery.entries(&run.id)?[0].id;
        delivery.require_review(id, "review")?;
        assert!(delivery.approve(id).is_err());
        delivery.refreshed_attachment(id, "editing")?;
        assert!(entries(root, &run.id, true)?.is_empty());
        delivery.approve(id)?;
        assert_eq!(entries(root, &run.id, true)?.len(), 1);
        assert_eq!(delivery.runs()?[0].delay_max, 22);
        for _ in 0..32 { assert!((12..=22).contains(&random_pause(12, 22).as_secs())); }
        Ok(())
    }
}
