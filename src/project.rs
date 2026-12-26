use crate::{batch::Condition, mail::Draft};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io::{self, Read, Write}, path::{Path, PathBuf}};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const BOOK: &str = "table.xlsx";
const DOCS: [&str; 2] = ["main.docx", "alternative.docx"];
const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_SETTINGS: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub sheet: String,
    pub header: usize,
    pub fields: [Option<BTreeMap<String, Option<usize>>>; 2],
    #[serde(default)]
    pub protected: [Vec<crate::office::Zone>; 2],
    pub rule_column: Option<usize>,
    pub condition: Condition,
    pub expected: String,
    pub filename_column: Option<usize>,
    pub mail: Draft,
}

pub struct Opened {
    pub settings: Settings,
    pub book: PathBuf,
    pub documents: [Option<PathBuf>; 2],
}

pub fn save(destination: &Path, settings: &Settings, book: &Path, documents: [Option<&Path>; 2]) -> Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(destination.parent().context("Нет папки проекта")?)?;
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    {
        let mut archive = ZipWriter::new(temporary.as_file_mut());
        archive.start_file("project.json", options)?;
        let json = serde_json::to_vec_pretty(settings)?;
        ensure!(json.len() as u64 <= MAX_SETTINGS, "Настройки проекта слишком большие");
        archive.write_all(&json)?;
        for (name, path) in [(BOOK, Some(book)), (DOCS[0], documents[0]), (DOCS[1], documents[1])] {
            if let Some(path) = path {
                let mut file = File::open(path)?;
                ensure!(file.metadata()?.len() <= MAX_FILE, "Файл {name} слишком большой");
                archive.start_file(name, options)?;
                io::copy(&mut file, &mut archive)?;
            }
        }
        archive.finish()?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist(destination).context("Не удалось сохранить проект")?;
    Ok(())
}

pub fn open(source: &Path, workdir: &Path) -> Result<Opened> {
    let mut archive = ZipArchive::new(File::open(source)?)?;
    let mut json = Vec::new();
    archive.by_name("project.json")?.take(MAX_SETTINGS + 1).read_to_end(&mut json)?;
    ensure!(json.len() as u64 <= MAX_SETTINGS, "Настройки проекта слишком большие");
    let settings: Settings = serde_json::from_slice(&json)?;
    ensure!(settings.version == 1, "Эта версия файла проекта не поддерживается");
    let unpack = |archive: &mut ZipArchive<File>, name| -> Result<PathBuf> {
        let entry = archive.by_name(name)?;
        ensure!(entry.size() <= MAX_FILE, "Файл {name} слишком большой");
        let path = workdir.join(name);
        let mut file = File::create_new(&path)?;
        let bytes = io::copy(&mut entry.take(MAX_FILE + 1), &mut file)?;
        ensure!(bytes <= MAX_FILE, "Файл {name} слишком большой");
        Ok(path)
    };
    let book = unpack(&mut archive, BOOK)?;
    let mut documents = [None, None];
    for (index, fields) in settings.fields.iter().enumerate() {
        if fields.is_some() {
            documents[index] = Some(unpack(&mut archive, DOCS[index])?);
        }
    }
    Ok(Opened { settings, book, documents })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_restores_assets_and_mail_settings_without_vault() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let book = dir.path().join("input.xlsx");
        let template = dir.path().join("template.docx");
        let package = dir.path().join("test.mailer");
        let work = tempfile::tempdir()?;
        std::fs::write(&book, "book fixture")?;
        std::fs::write(&template, "template fixture")?;
        let mut settings = Settings {
            version: 1, sheet: "Данные".into(), header: 2, fields: [Some(BTreeMap::new()), None], protected: Default::default(),
            rule_column: None, condition: Condition::Filled, expected: String::new(),
            filename_column: Some(0), mail: Draft::default(),
        };
        settings.protected[0].push(crate::office::Zone::new(0,[0.2,0.65],[0.8,0.72]));
        settings.mail.recipients.insert(3);
        settings.mail.profile_id = Some("local-profile".into());
        save(&package, &settings, &book, [Some(&template), None])?;
        let archive = ZipArchive::new(File::open(&package)?)?;
        assert_eq!(archive.len(), 3);
        let opened = open(&package, work.path())?;
        assert_eq!(opened.settings.header, 2);
        assert_eq!(opened.settings.protected,settings.protected);
        assert_eq!(opened.settings.mail.profile_id.as_deref(), Some("local-profile"));
        assert!(opened.settings.mail.recipients.contains(&3));
        assert_eq!(std::fs::read(opened.book)?, b"book fixture");
        assert_eq!(std::fs::read(opened.documents[0].as_ref().unwrap())?, b"template fixture");
        Ok(())
    }
}
