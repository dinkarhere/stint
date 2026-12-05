//! Write/Preview Markdown editor shared by the notes and entry dialogs.

use egui::{ScrollArea, TextEdit, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Write,
    Preview,
}

/// `focus`: move keyboard focus into the text area (pass `true` once, on open).
pub fn editor(
    ui: &mut Ui,
    text: &mut String,
    tab: &mut Tab,
    cache: &mut CommonMarkCache,
    focus: bool,
) {
    ui.horizontal(|ui| {
        ui.selectable_value(tab, Tab::Write, "Write");
        ui.selectable_value(tab, Tab::Preview, "Preview");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak("Markdown: # heading  - list  **bold**  `code`");
        });
    });

    // Both tabs use the same height so the dialog doesn't jump when switching.
    const HEIGHT: f32 = 200.0;
    match tab {
        Tab::Write => {
            ScrollArea::vertical()
                .id_salt("md_write")
                .max_height(HEIGHT)
                .show(ui, |ui| {
                    let resp = ui.add(
                        TextEdit::multiline(text)
                            .hint_text("What did you get done? Decisions, links, next steps…")
                            .font(egui::TextStyle::Monospace)
                            .min_size(egui::vec2(0.0, HEIGHT))
                            .desired_width(f32::INFINITY),
                    );
                    if focus {
                        resp.request_focus();
                    }
                });
        }
        Tab::Preview => {
            ScrollArea::vertical()
                .id_salt("md_preview")
                .max_height(HEIGHT)
                .show(ui, |ui| {
                    ui.set_min_height(HEIGHT);
                    ui.set_width(ui.available_width());
                    if text.trim().is_empty() {
                        ui.weak("Nothing to preview yet.");
                    } else {
                        CommonMarkViewer::new().show(ui, cache, text);
                    }
                });
        }
    }
}
