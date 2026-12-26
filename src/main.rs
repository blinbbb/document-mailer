#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
mod mail;
mod mail_ui;
mod office;
mod geometry;
mod pdf_preview;
mod doc_editor;
mod editor_toolbar;
mod project;
mod theme;
mod ui;
mod vault;
#[cfg(test)]
mod ui_snapshot;

fn main() -> eframe::Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|argument| argument == "--check-installation") {
        let fixture = args.next().map(std::path::PathBuf::from);
        let result = office::Office::discover().check_bundle(fixture.as_deref());
        if let Err(error) = &result {
            eprintln!("{error:#}");
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0]).with_min_inner_size([840.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("Подготовка документов", options, Box::new(|context| {
        Ok(Box::new(ui::Mailer::new(&context.egui_ctx)?))
    }))
}
