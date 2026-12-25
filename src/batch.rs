use crate::office::{Office, PageLayout, replacement};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::{Path, PathBuf}};

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Condition {
    Filled,
    Empty,
    Equals,
}

#[derive(Clone)]
pub struct Rule {
    pub column: usize,
    pub condition: Condition,
    pub expected: String,
}

impl Rule {
    pub fn matches(&self, row: &[String]) -> bool {
        let value = cell(row, self.column).trim();
        match self.condition {
            Condition::Filled => !value.is_empty(),
            Condition::Empty => value.is_empty(),
            Condition::Equals => value == self.expected.trim(),
        }
    }
}

#[derive(Clone)]
pub struct Template {
    pub document: PathBuf,
    pub fields: BTreeMap<String, Option<usize>>,
}

pub fn cell(row: &[String], column: usize) -> &str {
    row.get(column).map(String::as_str).unwrap_or_default()
}

pub fn prepare(office: &Office, row: &[String], template: &Template, docx: &Path, pdf: &Path) -> Result<()> {
    let text = office.word_text(&template.document)?;
    let data: Vec<_> = template.fields.values().flatten().map(|col| cell(row, *col)).collect();
    let mut prefix = "DOCMAILERPLACEHOLDER".to_owned();
    while text.contains(&prefix) || data.iter().any(|value| value.contains(&prefix))
        || template.fields.keys().any(|tag| tag.contains(&prefix)) {
        prefix.push('X');
    }
    let mut prepare = Vec::new();
    let mut replace = Vec::new();
    for (index, (tag, column)) in template.fields.iter().enumerate() {
        let column = column.with_context(|| format!("Выберите столбец для поля {tag}"))?;
        let temporary_tag = format!("{prefix}{index}END");
        prepare.push(replacement(tag, &temporary_tag));
        replace.push(replacement(&temporary_tag, cell(row, column)));
    }
    prepare.extend(replace);
    office.patch_doc(&template.document, &[docx], prepare)?;
    let rendered_text = office.word_text(docx)?;
    ensure!(!rendered_text.contains(&prefix), "В документе остались незаполненные поля");
    office.strict_pdf(docx, pdf)
}

pub fn layout_warning(before: &PageLayout, after: &PageLayout) -> Option<String> {
    if after.lines.len() > before.lines.len() {
        return Some(format!("Страниц стало больше: {} → {}. Проверьте разрывы и длинные поля.",
            before.lines.len(), after.lines.len()));
    }
    let pages = before.lines.iter().zip(&after.lines).enumerate()
        .filter_map(|(index, (old, new))| (new > old).then(|| (index + 1).to_string()))
        .collect::<Vec<_>>();
    if pages.is_empty() { return None; }
    Some(format!("На страницах {} стало больше строк. Проверьте, помещается ли текст.", pages.join(", ")))
}

pub fn review_pdf(office: &Office, docx: &Path, pdf: &Path) -> Result<()> {
    let folder = pdf.parent().context("У PDF нет папки")?;
    let temporary = tempfile::tempdir_in(folder)?;
    let rendered = temporary.path().join("review.pdf");
    office.strict_pdf(docx, &rendered)?;
    let mut original = std::fs::File::open(&rendered)?;
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    std::io::copy(&mut original, staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    staged.persist(pdf).context("Не удалось заменить PDF. Закройте его и повторите проверку.")?;
    Ok(())
}

pub fn output_name(row: usize, value: &str) -> String {
    let title: String = value.trim().chars().take(70).map(|character| {
        if character.is_control() || r#"<>:"/\|?*"#.contains(character) { '_' } else { character }
    }).collect();
    let title = title.trim_end_matches(['.', ' ']);
    if title.is_empty() { format!("Строка {}", row + 1) } else { format!("{} - {title}", row + 1) }
}
