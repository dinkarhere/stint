//! Stint: a small desktop app for tracking time per project/task
//! with Markdown notes that copy cleanly into Notion or any notes app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod export;
mod menubar;
mod model;
mod notion;
mod store;
mod timefmt;
mod ui;

use std::path::PathBuf;

use anyhow::{Context, Result};

/// `STINT_DB` overrides the location (handy for testing).
fn database_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("STINT_DB") {
        return Ok(PathBuf::from(path));
    }
    let dirs = directories::ProjectDirs::from("com", "stint", "Stint")
        .context("couldn't determine your home folder")?;
    Ok(dirs.data_dir().join("stint.sqlite3"))
}

fn open_store() -> Result<store::Store> {
    store::Store::open(&database_path()?)
}

/// Shown instead of the main window when the database can't be opened,
/// because a Finder-launched app has no visible stderr.
struct StartupError(String);

impl eframe::App for StartupError {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Stint couldn't start");
            ui.add_space(8.0);
            ui.label(&self.0);
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Stint")
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Stint",
        options,
        Box::new(|cc| {
            Ok(match open_store() {
                Ok(store) => Box::new(ui::App::new(store, &cc.egui_ctx)) as Box<dyn eframe::App>,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    Box::new(StartupError(format!("{e:#}")))
                }
            })
        }),
    )
}
