use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use wordcraft_engine::{Session, doc::Document, io};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::Write,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone)]
pub struct Office {
    pub grid: PathBuf,
}

#[derive(Clone, Debug)]
pub struct PageLayout {
    pub pages: Vec<PageGeometry>,
}

/// Rectangles in normalized page coordinates, not raster pixels; survive zoom and DPI.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Zone { pub page: usize, pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32 }
impl Zone {
    pub fn new(page: usize, a: [f32; 2], b: [f32; 2]) -> Self {
        Self { page, x0:a[0].min(b[0]).clamp(0.0,1.0), y0:a[1].min(b[1]).clamp(0.0,1.0),
            x1:a[0].max(b[0]).clamp(0.0,1.0), y1:a[1].max(b[1]).clamp(0.0,1.0) }
    }
    pub fn valid(self) -> bool {
        [self.x0,self.y0,self.x1,self.y1].iter().all(|v|v.is_finite() && (0.0..=1.0).contains(v))
            && self.x1-self.x0 > 0.001 && self.y1-self.y0 > 0.0005
    }
    pub fn overlap(self, other: Self) -> f32 {
        if self.page != other.page { return 0.0; }
        (self.x1.min(other.x1)-self.x0.max(other.x0)).max(0.0)
         * (self.y1.min(other.y1)-self.y0.max(other.y0)).max(0.0)
    }
}
#[derive(Clone, Debug, Default)]
pub struct PageGeometry { pub text: Vec<Zone>, pub objects: Vec<Zone> }

pub const WORD_RENDER_SCALE: f32 = 3.0;

/// Keep document coordinates independent of the GPU texture budget.
#[derive(Clone)]
pub struct WordPageTexture {
    pub handle: eframe::egui::TextureHandle,
    raster_size: eframe::egui::Vec2,
}
impl WordPageTexture {
    pub fn size_vec2(&self) -> eframe::egui::Vec2 { self.raster_size }
}
pub fn word_page_texture(ctx: &eframe::egui::Context, name: &str, data: &[u8]) -> Result<WordPageTexture> {
    use eframe::egui;
    let mut image = image::load_from_memory(data)?.into_rgba8();
    let raster_size = egui::vec2(image.width() as f32, image.height() as f32);
    let limit = ctx.input(|i| i.max_texture_side).clamp(1, u32::MAX as usize) as u32;
    if image.width().max(image.height()) > limit {
        let scale = limit as f64 / image.width().max(image.height()) as f64;
        let width = ((image.width() as f64 * scale).floor() as u32).max(1);
        let height = ((image.height() as f64 * scale).floor() as u32).max(1);
        image = image::imageops::resize(&image, width, height, image::imageops::FilterType::Lanczos3);
    }
    let size = [image.width() as usize, image.height() as usize];
    let handle = ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()), egui::TextureOptions::LINEAR);
    Ok(WordPageTexture { handle, raster_size })
}

#[cfg(test)]
#[test]
fn word_page_texture_preserves_coordinates_on_low_texture_budget() -> Result<()> {
    use eframe::egui;
    let ctx = egui::Context::default();
    let png = image::RgbaImage::from_pixel(2100, 2376, image::Rgba([255, 255, 255, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(png).write_to(&mut bytes, image::ImageFormat::Png)?;
    let low = word_page_texture(&ctx, "low", bytes.get_ref())?;
    assert_eq!(low.size_vec2(), egui::vec2(2100.0, 2376.0));
    assert_eq!(low.handle.size()[1], 2048);
    let _ = ctx.run(egui::RawInput { max_texture_side: Some(4096), ..Default::default() }, |_| {});
    let high = word_page_texture(&ctx, "high", bytes.get_ref())?;
    assert_eq!(high.size_vec2(), low.size_vec2());
    assert_eq!(high.handle.size(), [2100, 2376]);
    Ok(())
}

pub struct WordSelection {
    anchor: Value,
    focus: Value,
    pub text: String,
    pub size: Option<f64>,
}

impl WordSelection {
    pub fn command(&self) -> Value {
        json!({"command": "select.range", "params": {"anchor": self.anchor, "focus": self.focus}})
    }

    pub fn replace_with(&self, text: &str) -> Vec<Value> {
        vec![self.command(), insert_text(text)]
    }
}

pub fn place_caret(page: usize, x: f32, y: f32) -> Value {
    json!({"command": "caret.set", "params": {"page": page, "x": x, "y": y}})
}

pub fn insert_text(text: &str) -> Value {
    json!({"command": "text.insert", "params": {"text": text, "raw": true}})
}

impl Office {
    pub fn discover() -> Self {
        Self {
            grid: engine_path("GridCraft", "gridcraft-cli.exe"),
        }
    }

    pub fn check_bundle(&self, fixture: Option<&Path>) -> Result<()> {
        let expected = std::env::current_exe()?.with_file_name("engines");
        ensure!(self.grid.starts_with(&expected), "В сборке отсутствует движок GridCraft");
        let mut document = if let Some(path) = fixture {
            open_word(path)?
        } else {
            let mut session = Session::new(Document::new());
            word_command(&mut session, "text.insert", &json!({"text": "Проверка DOCX и PDF", "raw": true}))?;
            session
        };
        ensure!(render_word_page(&mut document, 0)?.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Встроенный движок не построил предпросмотр");
        let directory = tempfile::tempdir()?;
        let pdf = directory.path().join("check.pdf");
        word_command(&mut document, "file.save", &json!({"path": pdf, "strict": true}))?;
        ensure!(fs::read(pdf)?.starts_with(b"%PDF-"), "Встроенный движок не создал PDF");
        run_grid(&self.grid, ["--version"])?;
        Ok(())
    }

    pub fn page_layout(&self, source: &Path) -> Result<PageLayout> {
        use wordcraft_engine::layout::{Placed, para::ClKind, turn_point};
        let session = open_word(source)?;
        let layout = session.export_layout();
        let pages = layout.pages.iter().enumerate().map(|(index, page)| {
            let zone = |x:f32,y:f32,w:f32,h:f32| Zone::new(index,[x/page.w,y/page.h],[(x+w)/page.w,(y+h)/page.h]);
            let mut out = PageGeometry::default();
            // The very same positioned text / objects that WordCraft exports to PDF.
            // Ignore spaces, inline anchors and layout-only cells. Graphic backgrounds that
            // occupy most of the page are intentionally excluded: designate a zone for those.
            for item in page.items.iter().chain(&page.header).chain(&page.footer) {
                match item {
                    Placed::Lines { para, l0, l1, x, y, turn, .. } => {
                        if let Some(first) = para.lines.get(*l0) {
                            for line in para.lines.get(*l0..*l1).unwrap_or_default() {
                                let baseline = line.baseline - first.top;
                                for k in line.c0..line.c1 {
                                    if !para.clusters.get(k).is_some_and(|c| c.kind == ClKind::Text && c.g1 > c.g0) { continue; }
                                    if let (Some(left), Some(right)) = (line.cl_left(k),line.cl_right(k)) {
                                        let a = turn_point(*turn,*x,*y,left.min(right),baseline-line.text_asc);
                                        let b = turn_point(*turn,*x,*y,left.max(right),baseline+line.text_desc);
                                        let z = Zone::new(index,[a.0/page.w,a.1/page.h],[b.0/page.w,b.1/page.h]);
                                        if z.valid() { out.text.push(z); }
                                    }
                                }
                            }
                        }
                    }
                    Placed::Image { rect, spin, .. } | Placed::Shape { rect, spin, .. } | Placed::Graphic { rect, spin, .. } => {
                        let r = spin.bounds(*rect);
                        let z=zone(r.x,r.y,r.w,r.h);
                        if z.valid() && z.x1-z.x0 < 0.95 && z.y1-z.y0 < 0.85
                            && (z.x1-z.x0)*(z.y1-z.y0) < 0.45 { out.objects.push(z); }
                    }
                    Placed::Rule { x0,y0,x1,y1,.. } if (x1-x0).abs() > 15.0 && (y1-y0).abs() < 3.0 => {
                        let z=zone(x0.min(*x1),y0.min(*y1)-1.5,(x1-x0).abs(),(y1-y0).abs()+3.0);
                        if z.valid() { out.objects.push(z); }
                    }
                    _ => {}
                }
            }
            out
        }).collect();
        Ok(PageLayout { pages })
    }

    pub fn sheets(&self, source: &Path) -> Result<Vec<Sheet>> {
        let info: Value =
            serde_json::from_slice(&run_grid(&self.grid, ["info".as_ref(), source.as_os_str(), "--json".as_ref()])?)?;
        let sheets = info["sheets"].as_array().context("GridCraft не вернул список листов")?;
        sheets.iter().map(|value| {
            Ok(Sheet {
                name: value["name"].as_str().context("Лист без имени")?.to_owned(),
                end: value["usedRange"].as_str().and_then(|range| range.rsplit(':').next())
                    .unwrap_or("A1").to_owned(),
            })
        }).collect()
    }

    pub fn cells(&self, source: &Path, sheet: &Sheet, formulas: bool) -> Result<Vec<Vec<String>>> {
        let range = format!("A1:{}", sheet.end);
        let mut args = vec!["cat".as_ref(), source.as_os_str(), "--sheet".as_ref(),
            sheet.name.as_ref(), "--range".as_ref(), range.as_ref(), "--csv".as_ref()];
        if formulas {
            args.push("--formulas".as_ref());
        }
        let output = run_grid(&self.grid, args)?;
        csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(output.as_slice())
            .records().map(|row| Ok(row?.iter().map(str::to_owned).collect())).collect()
    }

    pub fn save_book(&self, source: &Path, destination: &Path,
        edits: &BTreeMap<(String, usize, usize), String>) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("cells.jsonl");
        let mut writer = fs::File::create(&script)?;
        for ((sheet, row, column), input) in edits {
            writeln!(writer, "{}", json!({
                "command": "cell.set", "params": {"sheet": sheet, "cell": address(*row, *column), "input": input}
            }))?;
        }
        drop(writer);
        run_grid(&self.grid, ["run".as_ref(), "--in".as_ref(), source.as_os_str(),
            "--script".as_ref(), script.as_os_str(), "--out".as_ref(), destination.as_os_str(),
            "--quiet".as_ref()])?;
        ensure!(destination.is_file(), "GridCraft не сохранил файл");
        Ok(())
    }

    pub fn word_text(&self, source: &Path) -> Result<String> {
        let doc = io::open_path(source).map_err(anyhow::Error::msg)?;
        let bytes = io::save_bytes("document.txt", &doc).map_err(anyhow::Error::msg)?;
        Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
    }

    pub fn pages(&self, source: &Path) -> Result<usize> {
        Ok(open_word(source)?.layout().pages.len())
    }

    pub fn render(&self, source: &Path, page: usize) -> Result<Vec<u8>> {
        render_word_page(&mut open_word(source)?, page)
    }

    pub fn select_on_page(&self, source: &Path, page: usize,
        start: (f32, f32), end: (f32, f32)) -> Result<(WordSelection, Vec<u8>)> {
        let mut session = open_word(source)?;
        word_command(&mut session, "caret.set", &json!({"page": page, "x": start.0, "y": start.1}))?;
        word_command(&mut session, "caret.set", &json!({"page": page, "x": end.0, "y": end.1, "extend": true}))?;
        let mut response = word_command(&mut session, "document.selection", &json!({}))?;
        let anchor = response["anchor"].take();
        let focus = response["focus"].take();
        let text = response["text"].as_str().unwrap_or_default();
        ensure!(anchor.is_object() && focus.is_object() && anchor != focus && !text.trim().is_empty(),
            "Текст не выделен. Протяните указатель от начала текста до конца.");
        let size = response["format"]["size"].as_f64();
        // Highlight the temporary session used for preview, without changing the saved document.
        word_command(&mut session, "format.highlight", &json!({"color": "yellow"}))?;
        Ok((WordSelection { anchor, focus, text: text.to_owned(), size }, render_word_page(&mut session, page)?))
    }

    pub fn patch_doc(&self, source: &Path, output: &[&Path], commands: Vec<Value>) -> Result<()> {
        let mut session = open_word(source)?;
        for action in commands {
            let id = action["command"].as_str().context("У операции DOCX нет команды")?;
            word_command(&mut session, id, &action["params"])?;
        }
        for path in output {
            word_command(&mut session, "file.save", &json!({"path": path}))?;
            ensure!(path.is_file(), "WordCraft не создал {}", path.display());
            if path.extension() == Some("pdf".as_ref()) {
                use std::io::Read;
                let mut header = [0; 5];
                fs::File::open(path)?.read_exact(&mut header)?;
                ensure!(&header == b"%PDF-", "WordCraft вернул повреждённый PDF");
            }
        }
        Ok(())
    }

    pub fn strict_pdf(&self, source: &Path, output: &Path) -> Result<()> {
        word_command(&mut open_word(source)?, "file.save", &json!({"path": output, "strict": true}))?;
        use std::io::Read;
        let mut header = [0; 5];
        fs::File::open(output).context("WordCraft не создал PDF")?
            .read_exact(&mut header).context("WordCraft вернул неполный PDF")?;
        ensure!(&header == b"%PDF-", "WordCraft вернул повреждённый PDF");
        Ok(())
    }
}

pub(crate) fn open_word(path: &Path) -> Result<Session> {
    let document = io::open_path(path).map_err(anyhow::Error::msg)
        .with_context(|| format!("Не удалось открыть DOCX {}", path.display()))?;
    let mut session = Session::new(document);
    session.path = Some(path.to_owned());
    Ok(session)
}

pub(crate) fn word_command(session: &mut Session, id: &str, params: &Value) -> Result<Value> {
    session.run(id, params).map_err(|error| anyhow::anyhow!("{id}: {error}"))
}

pub(crate) fn render_word_page(session: &mut Session, page: usize) -> Result<Vec<u8>> {
    let temp = tempfile::tempdir()?;
    let png = temp.path().join("page.png");
    word_command(session, "file.exportPng", &json!({
        "path": png, "page": page + 1, "scale": WORD_RENDER_SCALE, "strict": true
    }))?;
    Ok(fs::read(png)?)
}

pub fn open_docx(path: &Path) -> Result<()> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE},
        UI::{Shell::{ShellExecuteW, SE_ERR_NOASSOC, SE_ERR_ASSOCINCOMPLETE}, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    ensure!(path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("docx")) && path.is_file(),
        "Файл DOCX недоступен");
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    // ShellExecuteW reads the terminated strings during the call. Balance successful COM initialization.
    let code = unsafe {
        let initialized = CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) >= 0;
        let code = ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL) as isize;
        if initialized { CoUninitialize(); }
        code
    };
    if code == SE_ERR_NOASSOC as isize || code == SE_ERR_ASSOCINCOMPLETE as isize {
        bail!("В Windows не выбрано приложение для DOCX. Назначьте редактор через «Открыть с помощью».");
    }
    ensure!(code > 32, "Windows не смогла открыть DOCX (код {code})");
    Ok(())
}

pub struct Sheet {
    pub name: String,
    pub end: String,
}

pub fn address(row: usize, mut column: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push((b'A' + (column % 26) as u8) as char);
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    format!("{}{}", name.iter().rev().collect::<String>(), row + 1)
}

pub fn tags(text: &str) -> BTreeSet<String> {
    let pattern = Regex::new(r"\{\{[^{}\r\n]+\}\}").expect("fixed placeholder pattern");
    pattern.find_iter(text).map(|item| item.as_str().to_owned()).collect()
}

pub fn replacement(from: &str, to: &str) -> Value {
    json!({"command": "edit.replaceAll", "params": {
        "text": from, "with": to, "matchCase": true, "special": false
    }})
}

fn engine_path(name: &str, exe: &str) -> PathBuf {
    if let Ok(current) = std::env::current_exe() {
        let bundled = current.with_file_name("engines").join(name).join(exe);
        if bundled.is_file() {
            return bundled;
        }
    }
    let installed = PathBuf::from(r"C:\Program Files\ArtCraft").join(name).join(exe);
    if installed.is_file() {
        return installed;
    }
    PathBuf::from(exe)
}

fn run_grid<I, S>(exe: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new(exe)
        .args(args).creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null()).output().with_context(|| format!("Не удалось запустить {}", exe.display()))?;
    if !output.status.success() {
        bail!("{}: {}", exe.file_name().unwrap_or_default().to_string_lossy(),
            String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

#[cfg(test)]
pub(crate) fn make_text_fixture(path: &Path, text: &str) -> Result<()> {
    let mut session = Session::new(Document::new());
    word_command(&mut session, "text.insert", &json!({"text": text, "raw": true}))?;
    word_command(&mut session, "file.save", &json!({"path": path}))?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn make_book_fixture(path: &Path) -> Result<()> {
    let office=Office::discover();
    run_grid(&office.grid, ["run".as_ref(), "--sample".as_ref(), "grades".as_ref(),
        "--out".as_ref(), path.as_os_str(), "--quiet".as_ref()])?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn make_certificate_fixture(path: &Path) -> Result<()> {
    let mut session=Session::new(Document::new());
    let mut run=|id:&str, params:Value| word_command(&mut session,id,&params);
    run("para.alignCenter",json!({}))?;
    run("format.size",json!({"size":34}))?;
    run("format.bold",json!({}))?;
    run("text.insert",json!({"text":"ДИПЛОМ","raw":true}))?;
    run("text.newParagraph",json!({}))?;
    run("format.size",json!({"size":15}))?;
    run("format.bold",json!({}))?;
    for text in ["Демонстрационный получатель", "За успешное участие в учебном конкурсе",
        "Учебный проект · 2026", "Документ с тестовыми данными, не является официальным"] {
        run("text.insert",json!({"text":text,"raw":true}))?;
        run("text.newParagraph",json!({}))?;
    }
    run("caret.docStart",json!({}))?;
    for (kind,x,y,w,h,color) in [
        ("rectangle",80,35,450,14,"244BAB"),
        ("rectangle",125,290,360,5,"244BAB"),
        ("ellipse",255,560,95,95,"C3D7F9"),
        ("rectangle",80,730,450,14,"244BAB"),
    ] {
        run("insert.shape",json!({"kind":kind,"width":w,"height":h}))?;
        run("arrange.wrap",json!({"wrap":"behindText"}))?;
        run("arrange.bounds",json!({"page":0,"x":x,"y":y,"width":w,"height":h}))?;
        run("shape.fill",json!({"color":color}))?;
        run("caret.docStart",json!({}))?;
    }
    run("file.save",json!({"path":path}))?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn text_fixture_points(source: &Path, text: &str) -> Result<[(f32, f32); 2]> {
    let mut session = open_word(source)?;
    let mut point = |end: bool| -> Result<_> {
        word_command(&mut session, "select.text", &json!({"text": text}))?;
        word_command(&mut session, "select.collapse", &json!({"end": end}))?;
        let response = word_command(&mut session, "document.layout", &json!({}))?;
        let caret = &response["caret"];
        let x = caret["x"].as_f64().context("Нет координаты X")?;
        let y = caret["y"].as_f64().context("Нет координаты Y")?;
        let height = caret["h"].as_f64().context("Нет высоты строки")?;
        Ok((x as f32, (y + height / 2.0) as f32))
    };
    Ok([point(false)?, point(true)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::{Condition, Rule, Template, prepare};

    #[test]
    fn mouse_selection_replaces_only_the_chosen_copy_of_a_name() -> Result<()> {
        let office = Office::discover();
        let fixtures = tempfile::tempdir()?;
        let source = fixtures.path().join("duplicate.docx");
        let edited = fixtures.path().join("edited.docx");
        let text = "Ivan Petrov, Ivan Petrov";
        make_text_fixture(&source, text)?;
        let [start, end] = text_fixture_points(&source, "Ivan Petrov")?;
        for (start, end) in [(start, end), (end, start)] {
            let (selection, preview) = office.select_on_page(&source, 0, start, end)?;
            assert_eq!(selection.text, "Ivan Petrov");
            assert!(preview.starts_with(b"\x89PNG\r\n\x1a\n"));
            office.patch_doc(&source, &[&edited], selection.replace_with("{{ФИО}}"))?;
            assert_eq!(office.word_text(&edited)?.trim(), "{{ФИО}}, Ivan Petrov");
        }
        assert!(office.select_on_page(&source, 0, start, start).is_err());
        assert_eq!(office.word_text(&source)?.trim(), text);
        Ok(())
    }

    #[test]
    fn wrapped_lines_only_warn_when_they_reach_protected_zone() -> Result<()> {
        let office = Office::discover();
        let fixt = tempfile::tempdir()?;
        let source = fixt.path().join("source.docx");
        let edited = fixt.path().join("edited.docx");
        let pdf = fixt.path().join("edited.pdf");
        make_text_fixture(&source, "{{ФИО}}")?;
        let template = Template { document: source.clone(), fields: BTreeMap::from([("{{ФИО}}".into(), Some(0))]), protected: Vec::new() };
        let initial = office.page_layout(&source)?;
        prepare(&office, &["Short Name".into()], &template, &edited, &pdf)?;
        assert!(crate::batch::layout_warning(&initial, &office.page_layout(&edited)?, &[]).is_none());
        prepare(&office, &["A very long example name ".repeat(20)], &template, &edited, &pdf)?;
        let long = office.page_layout(&edited)?;
        assert!(long.pages.len() == initial.pages.len());
        assert!(crate::batch::layout_warning(&initial, &long, &[]).is_none());
        let target = long.pages[0].text.iter().copied().max_by(|a,b| a.y1.total_cmp(&b.y1)).unwrap();
        let zone=Zone::new(0,[0.05,target.y0],[0.95,target.y1+0.002]);
        assert!(crate::batch::layout_warning(&initial, &long, &[zone]).is_some());
        // Build a real floating rectangle covering the bottom wrapped line; compare actual
        // WordCraft export geometry after a round trip through DOCX, not just row counts.
        let protected_source=fixt.path().join("protected.docx");
        let layout=open_word(&source)?.export_layout();
        let (w,h)=(layout.pages[0].w,layout.pages[0].h);
        office.patch_doc(&source,&[&protected_source],vec![
            json!({"command":"caret.docStart","params":{}}),
            json!({"command":"insert.shape","params":{"kind":"rectangle","width":w*0.8,"height":(target.y1-target.y0)*h+4.0}}),
            json!({"command":"arrange.wrap","params":{"wrap":"behindText"}}),
            json!({"command":"arrange.bounds","params":{"page":0,"x":w*0.1,"y":target.y0*h,"width":w*0.8,"height":(target.y1-target.y0)*h+4.0}}),
        ])?;
        let initial_with_object=office.page_layout(&protected_source)?;
        assert!(!initial_with_object.pages[0].objects.is_empty(),"WordCraft layout did not report the protected shape");
        let protected_template=Template{document:protected_source,fields:template.fields.clone(),protected:Vec::new()};
        prepare(&office,&["A very long example name ".repeat(20)],&protected_template,&edited,&pdf)?;
        assert!(crate::batch::layout_warning(&initial_with_object,&office.page_layout(&edited)?,&[]).is_some());
        Ok(())
    }

    #[test]
    fn edited_workbook_drives_both_document_templates() -> Result<()> {
        let office = Office::discover();
        let fixtures = tempfile::tempdir()?;
        let book = fixtures.path().join("grades.xlsx");
        let edited = fixtures.path().join("edited.xlsx");
        run_grid(&office.grid, ["run".as_ref(), "--sample".as_ref(), "grades".as_ref(),
            "--out".as_ref(), book.as_os_str(), "--quiet".as_ref()])?;
        let original_sheet = office.sheets(&book)?.remove(0);
        let original = office.cells(&book, &original_sheet, true)?;
        let mut edits = BTreeMap::new();
        edits.insert((original_sheet.name.clone(), 1, 0), "Анна {{Получатель}}".into());
        edits.insert((original_sheet.name.clone(), 1, 1), "70".into());
        office.save_book(&book, &edited, &edits)?;
        let updated_sheet = office.sheets(&edited)?.remove(0);
        let values = office.cells(&edited, &updated_sheet, false)?;
        assert_eq!(values[1][0], "Анна {{Получатель}}");
        assert_eq!(values[1][5], "86.0");
        assert_eq!(office.cells(&edited, &updated_sheet, true)?[1][5], original[1][5]);
        assert_eq!(office.cells(&book, &original_sheet, true)?, original);

        let template = |title: &str| -> Result<Template> {
            let source = fixtures.path().join(format!("{title}-source.docx"));
            let document = fixtures.path().join(format!("{title}.docx"));
            make_text_fixture(&source, &format!("{title}: "))?;
            let png = office.render(&source, 0)?;
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            office.patch_doc(&source, &[&document], vec![
                json!({"command": "caret.set", "params": {"page": 0, "x": 275, "y": 75}}),
                json!({"command": "text.insert", "params": {"text": "{{Получатель}}", "raw": true}}),
            ])?;
            let fields = tags(&office.word_text(&document)?).into_iter().map(|tag| (tag, Some(0))).collect();
            Ok(Template { document, fields, protected: Vec::new() })
        };
        let standard = template("Основной")?;
        let alternative = template("Дополнительный")?;
        let rule = Rule { column: 1, condition: Condition::Equals, expected: "70".into() };
        for (index, label) in [(1, "Дополнительный"), (2, "Основной")] {
            let row = &values[index];
            let docx = fixtures.path().join(format!("{index}.docx"));
            let pdf = fixtures.path().join(format!("{index}.pdf"));
            prepare(&office, row, if rule.matches(row) { &alternative } else { &standard }, &docx, &pdf)?;
            let text = office.word_text(&docx)?;
            assert!(text.contains(label), "{text}");
            assert!(text.contains(&row[0]), "{text}");
            assert!(fs::read(pdf)?.starts_with(b"%PDF-"));
        }
        Ok(())
    }
}
