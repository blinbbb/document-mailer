use crate::office::{Office, PageLayout, Zone, replacement};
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
    pub protected: Vec<Zone>,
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

/// Warn about newly occupied protected geometry, not a harmless increase in line count.
/// User-defined zones take precedence on their page; otherwise use non-background images,
/// shapes and horizontal rules. Existing designed overlaps are ignored in automatic mode;
/// manual zones consider new/moved visible body ink; existing design text and footer
/// signatures are not text flowing into the zone from above.
pub fn layout_warning(before: &PageLayout, after: &PageLayout, protected: &[Zone]) -> Option<String> {
    if after.pages.len() > before.pages.len() {
        return Some(format!("Страниц стало больше: {} → {}. Проверьте разрывы и длинные поля.",
            before.pages.len(), after.pages.len()));
    }
    let overlap = |text: &[Zone], z: Zone| text.iter().map(|t| t.overlap(z)).sum::<f32>();
    let mut pages = Vec::new();
    for (index, (old, new)) in before.pages.iter().zip(&after.pages).enumerate() {
        let manual: Vec<_> = protected.iter().copied().filter(|z| z.page == index && z.valid()).collect();
        let zones = if manual.is_empty() { &new.objects } else { &manual };
        let collision = zones.iter().any(|&z| {
            if !manual.is_empty() { return crate::geometry::manual_collision(old,new,z); }
            let previous = old.objects.iter().copied().filter(|prior|
                    (prior.x0-z.x0).abs()+(prior.y0-z.y0).abs()+(prior.x1-z.x1).abs()+(prior.y1-z.y1).abs() < 0.12)
                    .map(|prior| overlap(&old.text, prior)).fold(0.0, f32::max);
            overlap(&new.text,z) > previous + 0.00002
        });
        if collision { pages.push((index+1).to_string()); }
    }
    if pages.is_empty() { None } else {
        Some(format!("Текст пересекает защищённую область (печать, линию или рисунок) на стр. {}.", pages.join(", ")))
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::PageGeometry;
    #[test]
    fn protected_geometry_catches_new_text_on_seal_but_not_extra_lines_above() {
        let zone=Zone::new(0,[0.15,0.72],[0.85,0.76]);
        let line=|y| Zone::new(0,[0.2,y],[0.8,y+0.02]);
        let before=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60)],objects:vec![zone], ..Default::default()}] };
        let harmless=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60),line(0.64),line(0.68)],objects:vec![zone], ..Default::default()}] };
        let collision=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60),line(0.73)],objects:vec![zone], ..Default::default()}] };
        assert!(layout_warning(&before,&harmless,&[]).is_none());
        assert!(layout_warning(&before,&collision,&[]).is_some());
        assert!(layout_warning(&before,&collision,&[zone]).is_some());
        assert!(layout_warning(&collision,&collision,&[]).is_none());
        assert!(layout_warning(&collision,&collision,&[zone]).is_none());
        // Static signature overlaps the bottom edge in both source and output; only
        // a new line flowing from above into the protected strip warrants review.
        let signature=Zone::new(0,[0.65,0.756],[0.84,0.773]);
        let fixed=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60),signature],objects:vec![zone],..Default::default()}] };
        let wrapped=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60),line(0.65),line(0.69),signature],objects:vec![zone],..Default::default()}] };
        let enters=PageLayout { pages:vec![PageGeometry{text:vec![line(0.60),line(0.735),signature],objects:vec![zone],..Default::default()}] };
        assert!(layout_warning(&fixed,&wrapped,&[zone]).is_none());
        assert!(layout_warning(&fixed,&enters,&[zone]).is_some());
        let extra=PageLayout { pages:vec![PageGeometry::default(),PageGeometry::default()] };
        assert!(layout_warning(&before,&extra,&[]).is_some());
    }
}
