//! Modal dialogs: notes after stopping a timer, log/edit entry, confirm delete.
//!
//! Dialogs only collect and validate input; they return an action and the
//! `App` performs the database work, so all persistence stays in one place.

use chrono::{DateTime, Local, Utc};
use egui::{Id, Key, Modal, Ui};
use egui_commonmark::CommonMarkCache;

use super::markdown::{self, Tab};
use crate::model::{Entry, EntryId, Project, ProjectId, validate_name, validate_notes};
use crate::store::EntryInput;
use crate::timefmt::{RangeText, format_duration};

pub enum Dialog {
    Notes(NotesDialog),
    Entry(EntryForm),
    ConfirmDelete { id: EntryId, label: String },
}

pub enum Action {
    None,
    Cancel,
    SaveNotes {
        id: EntryId,
        notes: String,
        copy: bool,
    },
    SaveEntry {
        id: Option<EntryId>,
        input: EntryInput,
    },
    Delete(EntryId),
}

impl Dialog {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        projects: &[Project],
        cache: &mut CommonMarkCache,
    ) -> Action {
        let ctx = ui.ctx().clone();
        // Escape cancels; clicking the backdrop is ignored so typed notes aren't lost.
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            return Action::Cancel;
        }
        Modal::new(Id::unique("hours_tracker_dialog"))
            .show(&ctx, |ui| {
                ui.set_width(560.0);
                match self {
                    Dialog::Notes(d) => d.ui(ui, cache),
                    Dialog::Entry(d) => d.ui(ui, projects, cache),
                    Dialog::ConfirmDelete { id, label } => confirm_delete_ui(ui, *id, label),
                }
            })
            .inner
    }
}

/// One-shot "focus on open". A modal's first frame is an invisible sizing
/// pass where focus requests are dropped, so wait for a real frame.
fn take_focus(ui: &Ui, pending: &mut bool) -> bool {
    if ui.is_sizing_pass() {
        return false;
    }
    std::mem::take(pending)
}

fn error_label(ui: &mut Ui, error: &Option<String>) {
    if let Some(e) = error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
}

// ---- Notes -------------------------------------------------------------

pub struct NotesDialog {
    id: EntryId,
    heading: String,
    notes: String,
    tab: Tab,
    /// Focus the first input on the dialog's first frame.
    focus_pending: bool,
    error: Option<String>,
}

impl NotesDialog {
    pub fn new(entry: &Entry, now: DateTime<Utc>) -> Self {
        Self {
            id: entry.id,
            heading: format!(
                "{} · {} · {}",
                entry.task,
                entry.project_name,
                format_duration(entry.duration_secs(now))
            ),
            notes: entry.notes.clone(),
            tab: Tab::Write,
            focus_pending: true,
            error: None,
        }
    }

    fn ui(&mut self, ui: &mut Ui, cache: &mut CommonMarkCache) -> Action {
        ui.heading("Session notes");
        ui.label(&self.heading);
        ui.add_space(6.0);
        let focus = take_focus(ui, &mut self.focus_pending);
        markdown::editor(ui, &mut self.notes, &mut self.tab, cache, focus);
        error_label(ui, &self.error);
        ui.add_space(6.0);

        let mut save = |copy: bool| match validate_notes(&self.notes) {
            Ok(notes) => Action::SaveNotes {
                id: self.id,
                notes,
                copy,
            },
            Err(e) => {
                self.error = Some(e);
                Action::None
            }
        };
        let mut action = Action::None;
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                action = save(false);
            }
            if ui.button("Save & copy").clicked() {
                action = save(true);
            }
            if ui.button("Skip").clicked() {
                action = Action::Cancel;
            }
        });
        action
    }
}

// ---- Log / edit entry ---------------------------------------------------

pub struct EntryForm {
    editing: Option<EntryId>,
    project_id: Option<ProjectId>,
    task: String,
    range: RangeText,
    notes: String,
    tab: Tab,
    /// Focus the first input on the dialog's first frame.
    focus_pending: bool,
    error: Option<String>,
}

impl EntryForm {
    /// Blank form for a past entry, defaulting to the hour that just ended.
    pub fn log(project_id: Option<ProjectId>, now: DateTime<Utc>) -> Self {
        let end = now - chrono::Duration::seconds(now.timestamp() % 60);
        Self {
            editing: None,
            project_id,
            task: String::new(),
            range: RangeText::from_range(&Local, end - chrono::Duration::hours(1), end),
            notes: String::new(),
            tab: Tab::Write,
            focus_pending: true,
            error: None,
        }
    }

    /// Only finished entries can be edited; running ones use [`NotesDialog`].
    pub fn edit(entry: &Entry, ended_at: DateTime<Utc>) -> Self {
        Self {
            editing: Some(entry.id),
            project_id: Some(entry.project_id),
            task: entry.task.clone(),
            range: RangeText::from_range(&Local, entry.started_at, ended_at),
            notes: entry.notes.clone(),
            tab: Tab::Write,
            focus_pending: true,
            error: None,
        }
    }

    fn validate(&self, now: DateTime<Utc>) -> Result<EntryInput, String> {
        let project_id = self.project_id.ok_or("Pick a project.")?;
        let task = validate_name("Task", &self.task)?;
        let (started_at, ended_at) = self.range.parse(&Local, now)?;
        let notes = validate_notes(&self.notes)?;
        Ok(EntryInput {
            project_id,
            task,
            started_at,
            ended_at,
            notes,
        })
    }

    fn ui(&mut self, ui: &mut Ui, projects: &[Project], cache: &mut CommonMarkCache) -> Action {
        ui.heading(if self.editing.is_some() {
            "Edit entry"
        } else {
            "Log past entry"
        });
        ui.add_space(6.0);

        egui::Grid::new("entry_form")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Project");
                super::project_picker(ui, "form_project", projects, &mut self.project_id);
                ui.end_row();

                ui.label("Task");
                let task = ui.add(
                    egui::TextEdit::singleline(&mut self.task)
                        .hint_text("Task name")
                        .desired_width(300.0),
                );
                if take_focus(ui, &mut self.focus_pending) {
                    task.request_focus();
                }
                ui.end_row();

                ui.label("Start");
                date_time_inputs(ui, &mut self.range.start_date, &mut self.range.start_time);
                ui.end_row();

                ui.label("End");
                date_time_inputs(ui, &mut self.range.end_date, &mut self.range.end_time);
                ui.end_row();
            });
        ui.weak("Dates as YYYY-MM-DD, times as 24-hour HH:MM, in your local time zone.");
        ui.add_space(6.0);

        markdown::editor(ui, &mut self.notes, &mut self.tab, cache, false);
        error_label(ui, &self.error);
        ui.add_space(6.0);

        let mut action = Action::None;
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                match self.validate(Utc::now()) {
                    Ok(input) => {
                        action = Action::SaveEntry {
                            id: self.editing,
                            input,
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            if ui.button("Cancel").clicked() {
                action = Action::Cancel;
            }
        });
        action
    }

    /// Lets the app surface database errors (e.g. a deleted project) in the form.
    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

fn date_time_inputs(ui: &mut Ui, date: &mut String, time: &mut String) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(date)
                .hint_text("2026-12-05")
                .desired_width(100.0),
        );
        ui.add(
            egui::TextEdit::singleline(time)
                .hint_text("09:30")
                .desired_width(60.0),
        );
    });
}

// ---- Confirm delete ----------------------------------------------------

fn confirm_delete_ui(ui: &mut Ui, id: EntryId, label: &str) -> Action {
    ui.heading("Delete entry?");
    ui.label(format!("\"{label}\" will be permanently deleted."));
    ui.add_space(8.0);
    let mut action = Action::None;
    ui.horizontal(|ui| {
        let delete =
            egui::Button::new(egui::RichText::new("Delete").color(ui.visuals().error_fg_color));
        if ui.add(delete).clicked() {
            action = Action::Delete(id);
        }
        if ui.button("Cancel").clicked() {
            action = Action::Cancel;
        }
    });
    action
}
