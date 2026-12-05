//! The history list: entries grouped by local day, each with Copy/Edit/Delete.

use chrono::{DateTime, Local, NaiveDate, Utc};
use egui::{CollapsingHeader, RichText, Ui, containers::Sides};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::export::{day_markdown, entry_markdown};
use crate::model::{Entry, EntryId};
use crate::timefmt::format_duration;

pub enum RowAction {
    None,
    Copy {
        markdown: String,
        what: &'static str,
    },
    Edit(EntryId),
    Delete(EntryId),
}

/// `entries` must be sorted newest first (as the store returns them).
pub fn list(
    ui: &mut Ui,
    entries: &[&Entry],
    now: DateTime<Utc>,
    cache: &mut CommonMarkCache,
) -> RowAction {
    let mut action = RowAction::None;
    for day in group_by_local_day(entries) {
        day_group(ui, &day, now, cache, &mut action);
        ui.add_space(10.0);
    }
    action
}

fn group_by_local_day<'a>(entries: &[&'a Entry]) -> Vec<Vec<&'a Entry>> {
    let mut groups: Vec<(NaiveDate, Vec<&Entry>)> = Vec::new();
    for &e in entries {
        let date = e.started_at.with_timezone(&Local).date_naive();
        match groups.last_mut() {
            Some((d, list)) if *d == date => list.push(e),
            _ => groups.push((date, vec![e])),
        }
    }
    groups.into_iter().map(|(_, list)| list).collect()
}

fn day_group(
    ui: &mut Ui,
    day: &[&Entry],
    now: DateTime<Utc>,
    cache: &mut CommonMarkCache,
    action: &mut RowAction,
) {
    let first = day[0];
    let total: i64 = day.iter().map(|e| e.duration_secs(now)).sum();
    Sides::new().shrink_left().truncate().show(
        ui,
        |ui| {
            let date = first
                .started_at
                .with_timezone(&Local)
                .format("%A, %-d %B %Y");
            ui.label(RichText::new(date.to_string()).strong().size(15.0));
            ui.weak(format_duration(total));
        },
        |ui| {
            if ui
                .small_button("Copy day")
                .on_hover_text("Copy this day as Markdown")
                .clicked()
            {
                *action = RowAction::Copy {
                    markdown: day_markdown(day, &Local, now),
                    what: "Day",
                };
            }
        },
    );
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (i, e) in day.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            entry_row(ui, e, now, cache, action);
        }
    });
}

fn entry_row(
    ui: &mut Ui,
    e: &Entry,
    now: DateTime<Utc>,
    cache: &mut CommonMarkCache,
    action: &mut RowAction,
) {
    let start = e.started_at.with_timezone(&Local).format("%H:%M");
    let span = match e.ended_at {
        Some(end) => format!("{start} – {}", end.with_timezone(&Local).format("%H:%M")),
        None => format!("{start} – now"),
    };
    // Buttons are laid out first; long task/project names truncate instead of overlapping.
    Sides::new().shrink_left().truncate().show(
        ui,
        |ui| {
            ui.monospace(span);
            ui.label(RichText::new(&e.task).strong())
                .on_hover_text(&e.task);
            ui.weak(&e.project_name);
        },
        |ui| {
            if ui.small_button("Delete").clicked() {
                *action = RowAction::Delete(e.id);
            }
            let edit_label = if e.is_running() { "Notes" } else { "Edit" };
            if ui.small_button(edit_label).clicked() {
                *action = RowAction::Edit(e.id);
            }
            if ui
                .small_button("Copy")
                .on_hover_text("Copy as Markdown")
                .clicked()
            {
                *action = RowAction::Copy {
                    markdown: entry_markdown(e, &Local, now),
                    what: "Entry",
                };
            }
            let duration = RichText::new(format_duration(e.duration_secs(now))).monospace();
            if e.is_running() {
                ui.label(duration.color(ui.visuals().warn_fg_color));
            } else {
                ui.label(duration);
            }
        },
    );
    if !e.notes.trim().is_empty() {
        CollapsingHeader::new("Notes")
            .id_salt(("notes", e.id))
            .show(ui, |ui| {
                CommonMarkViewer::new().show(ui, cache, &e.notes);
            });
    }
}
