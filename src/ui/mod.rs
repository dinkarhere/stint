//! Top-level window: projects sidebar, timer bar, history, status bar.

mod dialogs;
mod entries;
mod markdown;

use std::time::Duration;

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use egui::{Align, Key, Layout, RichText, Ui};
use egui_commonmark::CommonMarkCache;

use crate::menubar::{self, Command, MenuBar};
use crate::model::{Entry, EntryId, Project, ProjectId, validate_name};
use crate::notion::{self, NotionSync, SyncStatus};
use crate::store::Store;
use crate::timefmt::{format_clock, format_duration};
use dialogs::{Action, Dialog, EntryForm, NotesDialog, NotionDialog};
use entries::RowAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Period {
    Today,
    Week,
    Month,
    All,
}

impl Period {
    const ALL: [Period; 4] = [Period::Today, Period::Week, Period::Month, Period::All];

    fn label(self) -> &'static str {
        match self {
            Period::Today => "Today",
            Period::Week => "This week",
            Period::Month => "This month",
            Period::All => "All time",
        }
    }

    fn since(self, now: DateTime<Local>) -> Option<DateTime<Utc>> {
        let today = now.date_naive();
        let first_day = match self {
            Period::Today => today,
            Period::Week => {
                today - chrono::Days::new(u64::from(today.weekday().num_days_from_monday()))
            }
            Period::Month => today.with_day(1)?,
            Period::All => return None,
        };
        Some(local_midnight(first_day))
    }
}

/// Start of a local day. Some zones skip midnight on DST days; fall back to 01:00.
fn local_midnight(date: NaiveDate) -> DateTime<Utc> {
    [0, 1]
        .into_iter()
        .find_map(|h| {
            Local
                .from_local_datetime(&date.and_hms_opt(h, 0, 0)?)
                .earliest()
        })
        .map_or_else(
            || date.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc(),
            |d| d.to_utc(),
        )
}

struct Toast {
    text: String,
    is_error: bool,
    /// Set on the first frame the toast is drawn (the only place with the clock).
    shown_at: Option<f64>,
}

impl Toast {
    fn ttl(&self) -> f64 {
        if self.is_error { 8.0 } else { 2.5 }
    }
}

pub struct App {
    store: Store,
    projects: Vec<Project>,
    entries: Vec<Entry>,
    running: Option<Entry>,
    /// What the menu bar / shortcut resumes when no timer is running.
    last_finished: Option<Entry>,

    period: Period,
    project_filter: Option<ProjectId>,
    timer_project: Option<ProjectId>,
    timer_task: String,
    /// Focus the task field on the next frame (shortcut pressed with no history).
    focus_task: bool,
    new_project: String,

    dialog: Option<Dialog>,
    md_cache: CommonMarkCache,
    toast: Option<Toast>,

    /// `None` where unsupported or if creating it failed; the app works without it.
    menubar: Option<MenuBar>,
    notion: NotionSync,
    /// Set by Quit so the close request isn't turned into "hide to menu bar".
    quitting: bool,
}

impl App {
    pub fn new(store: Store, ctx: &egui::Context) -> Self {
        let (menubar, warning) = match MenuBar::new(ctx) {
            Ok((bar, warning)) => (Some(bar), warning),
            Err(e) => {
                // Expected on non-macOS platforms; only worth surfacing on macOS.
                let msg = format!("Menu bar timer unavailable: {e:#}");
                eprintln!("{msg}");
                (None, cfg!(target_os = "macos").then_some(msg))
            }
        };
        let mut app = Self {
            store,
            projects: Vec::new(),
            entries: Vec::new(),
            running: None,
            last_finished: None,
            period: Period::Week,
            project_filter: None,
            timer_project: None,
            timer_task: String::new(),
            focus_task: false,
            new_project: String::new(),
            dialog: None,
            md_cache: CommonMarkCache::default(),
            toast: None,
            menubar,
            notion: NotionSync::start(ctx, notion::token::load()),
            quitting: false,
        };
        app.reload();
        if let Some(w) = warning {
            app.error(w);
        }
        app
    }

    /// Re-reads everything shown. Cheap: one small local SQLite query each.
    fn reload(&mut self) {
        let since = self.period.since(Local::now());
        let result = (|| -> anyhow::Result<_> {
            Ok((
                self.store.list_projects()?,
                self.store.running_entry()?,
                self.store.list_entries(since)?,
                self.store.last_finished_entry()?,
            ))
        })();
        match result {
            Ok((projects, running, entries, last_finished)) => {
                self.projects = projects;
                self.running = running;
                self.entries = entries;
                self.last_finished = last_finished;
                let exists = |id: Option<ProjectId>, active_only: bool| {
                    id.is_some_and(|id| {
                        self.projects
                            .iter()
                            .any(|p| p.id == id && (p.active || !active_only))
                    })
                };
                if !exists(self.timer_project, true) {
                    self.timer_project = self.projects.iter().find(|p| p.active).map(|p| p.id);
                }
                if !exists(self.project_filter, false) {
                    self.project_filter = None;
                }
            }
            Err(e) => self.error(format!("Couldn't load data: {e:#}")),
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            is_error: false,
            shown_at: None,
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            is_error: true,
            shown_at: None,
        });
    }

    fn find_entry(&self, id: EntryId) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    // ---- Actions ---------------------------------------------------------

    fn add_project(&mut self) {
        let name = match validate_name("Project", &self.new_project) {
            Ok(n) => n,
            Err(e) => return self.error(e),
        };
        match self.store.add_project(&name) {
            Ok(p) => {
                self.new_project.clear();
                self.timer_project = Some(p.id);
                self.reload();
                self.info(format!("Added project \"{}\"", p.name));
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn delete_project(&mut self, id: ProjectId) {
        match self.store.delete_project(id) {
            Ok(()) => {
                self.reload();
                self.info("Project deleted");
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn start_timer(&mut self) {
        let Some(project_id) = self.timer_project else {
            return self.error("Pick a project first.");
        };
        let task = match validate_name("Task", &self.timer_task) {
            Ok(t) => t,
            Err(e) => return self.error(e),
        };
        match self.store.start_timer(project_id, &task, Utc::now()) {
            Ok(_) => {
                self.timer_task.clear();
                self.reload();
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// Ends the session and logs it to Notion. With `ask_notes`, opens the
    /// notes editor (Stop); without, it's a Pause that Resume picks up again.
    fn stop_timer(&mut self, ask_notes: bool) {
        let Some(running) = &self.running else { return };
        match self.store.stop_timer(running.id, Utc::now()) {
            Ok(stopped) => {
                self.notion.nudge();
                if ask_notes {
                    self.dialog = Some(Dialog::Notes(NotesDialog::new(&stopped, Utc::now())));
                } else {
                    self.info(format!(
                        "Paused \"{}\" ({}){}",
                        stopped.task,
                        format_duration(stopped.duration_secs(Utc::now())),
                        if self.notion.is_connected() {
                            " · logging to Notion"
                        } else {
                            ""
                        }
                    ));
                }
                self.reload();
            }
            Err(e) => {
                self.error(format!("{e:#}"));
                self.reload();
            }
        }
    }

    /// Global shortcut / menu bar: stop if running (and show the notes
    /// dialog), otherwise resume the last task, otherwise ask for a task.
    fn toggle_timer(&mut self, ctx: &egui::Context) {
        if self.running.is_some() {
            self.stop_timer(true);
            show_window(ctx);
            return;
        }
        if self.last_finished.is_none() {
            self.focus_task = true;
            show_window(ctx);
            return;
        }
        if let Err(e) = self.resume_last() {
            self.error(e);
            show_window(ctx);
        }
    }

    /// Starts a new session on the most recent task (after Pause or Stop).
    fn resume_last(&mut self) -> Result<(), String> {
        let Some(last) = self.last_finished.clone() else {
            return Err("Nothing to resume yet.".into());
        };
        match self
            .store
            .start_timer(last.project_id, &last.task, Utc::now())
        {
            Ok(_) => {
                self.reload();
                self.info(format!("Resumed \"{}\"", last.task));
                Ok(())
            }
            Err(e) => Err(format!("{e:#}")),
        }
    }

    fn handle_menubar(&mut self, ctx: &egui::Context) {
        let Some(bar) = &mut self.menubar else { return };
        for command in bar.poll() {
            match command {
                Command::Toggle => self.toggle_timer(ctx),
                Command::ShowWindow => show_window(ctx),
                Command::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let view = menubar::view(
            self.running.as_ref(),
            self.last_finished.as_ref(),
            Utc::now(),
        );
        if let Some(bar) = &mut self.menubar {
            bar.update(&view);
        }
    }

    fn open_editor(&mut self, id: EntryId) {
        let Some(entry) = self.find_entry(id) else {
            return;
        };
        self.dialog = Some(match entry.ended_at {
            Some(end) => Dialog::Entry(EntryForm::edit(entry, end)),
            None => Dialog::Notes(NotesDialog::new(entry, Utc::now())),
        });
    }

    fn copy(&mut self, ui: &Ui, markdown: String, what: &str) {
        ui.ctx().copy_text(markdown);
        self.info(format!("{what} copied as Markdown"));
    }

    fn apply_dialog_action(&mut self, ui: &Ui, action: Action) {
        match action {
            Action::None => {}
            Action::Cancel => self.dialog = None,
            Action::SaveNotes { id, notes, copy } => match self.store.update_notes(id, &notes) {
                Ok(()) => {
                    self.dialog = None;
                    self.notion.nudge();
                    self.reload();
                    if copy {
                        match self.store.entry(id) {
                            Ok(entry) => {
                                let md = crate::export::entry_markdown(&entry, &Local, Utc::now());
                                self.copy(ui, md, "Entry");
                            }
                            Err(e) => self.error(format!("Notes saved, but copy failed: {e:#}")),
                        }
                    } else {
                        self.info("Notes saved");
                    }
                }
                Err(e) => self.error(format!("{e:#}")),
            },
            Action::SaveEntry { id, input } => {
                let result = match id {
                    Some(id) => self.store.update_entry(id, &input),
                    None => self.store.add_entry(&input),
                };
                match result {
                    Ok(_) => {
                        self.dialog = None;
                        self.notion.nudge();
                        self.reload();
                        self.info(if id.is_some() {
                            "Entry updated"
                        } else {
                            "Entry logged"
                        });
                    }
                    Err(e) => {
                        if let Some(Dialog::Entry(form)) = &mut self.dialog {
                            form.set_error(format!("{e:#}"));
                        }
                    }
                }
            }
            Action::Delete(id) => {
                self.dialog = None;
                match self.store.delete_entry(id) {
                    Ok(()) => {
                        self.notion.nudge();
                        self.reload();
                        self.info("Entry deleted");
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            Action::SaveNotionToken(token) => match notion::token::save(&token) {
                Ok(()) => {
                    self.dialog = None;
                    self.notion.set_token(Some(token));
                    self.info("Connected to Notion. Loading your projects…");
                }
                Err(e) => {
                    if let Some(Dialog::Notion(d)) = &mut self.dialog {
                        d.set_error(format!("{e:#}"));
                    }
                }
            },
            Action::DisconnectNotion => {
                self.dialog = None;
                if let Err(e) = notion::token::clear() {
                    self.error(format!("{e:#}"));
                }
                self.notion.set_token(None);
                self.info("Disconnected from Notion. Sessions will wait until you reconnect.");
            }
        }
    }

    // ---- Layout ----------------------------------------------------------

    fn projects_panel(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.heading("Projects");
        ui.add_space(4.0);
        let connected = self.notion.is_connected();
        if connected {
            // Projects come from Notion (Active + Recurring); manage them there.
            ui.horizontal(|ui| {
                ui.weak("From Notion");
                let syncing = self.notion.status() == SyncStatus::Syncing;
                let refresh = ui
                    .add_enabled(!syncing, egui::Button::new("↻ Refresh").small())
                    .on_hover_text("Reload Active and Recurring projects from Notion");
                if refresh.clicked() {
                    self.notion.refresh_projects();
                }
            });
        } else {
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.new_project)
                        .hint_text("New project")
                        .desired_width(160.0),
                );
                let submitted = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.button("Add").clicked() || submitted {
                    self.add_project();
                }
            });
        }
        ui.add_space(6.0);
        if ui
            .button(if connected {
                "Notion settings"
            } else {
                "Connect Notion…"
            })
            .clicked()
        {
            self.dialog = Some(Dialog::Notion(NotionDialog::new(connected)));
        }
        ui.add_space(6.0);

        if !self.projects.iter().any(|p| p.active) {
            ui.weak(if connected {
                "No Active or Recurring projects in Notion yet. Set a project's Status in Notion, then Refresh."
            } else {
                "No projects yet. Add one above, or connect Notion."
            });
            if self.projects.is_empty() {
                return;
            }
        }

        let mut to_delete = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.selectable_value(&mut self.project_filter, None, "All projects");
            for p in &self.projects {
                let filter = &mut self.project_filter;
                egui::containers::Sides::new()
                    .shrink_left()
                    .truncate()
                    .show(
                        ui,
                        |ui| {
                            let label = if p.active {
                                RichText::new(&p.name)
                            } else {
                                RichText::new(&p.name).weak()
                            };
                            let hover = if p.active {
                                p.name.clone()
                            } else {
                                format!("{} (not Active in Notion: history only)", p.name)
                            };
                            ui.selectable_value(filter, Some(p.id), label)
                                .on_hover_text(hover)
                        },
                        |ui| {
                            // Notion projects are managed in Notion.
                            if p.notion_id.is_none() {
                                let del = ui
                                    .small_button("×")
                                    .on_hover_text("Delete project (only if it has no entries)");
                                if del.clicked() {
                                    to_delete = Some(p.id);
                                }
                            }
                        },
                    );
            }
        });
        if let Some(id) = to_delete {
            self.delete_project(id);
        }
    }

    fn timer_bar(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        // `shrink_left`: the right-hand button is laid out first, so the timer
        // controls get whatever width remains and never overlap it.
        let has_projects = !self.projects.is_empty();
        let (_, log_clicked) = egui::containers::Sides::new().shrink_left().show(
            ui,
            |ui| match self.running.clone() {
                Some(running) => self.running_controls(ui, &running),
                None => self.idle_controls(ui),
            },
            |ui| {
                ui.add_enabled(has_projects, egui::Button::new("+ Log past entry"))
                    .clicked()
            },
        );
        if log_clicked {
            let default = self.project_filter.or(self.timer_project);
            self.dialog = Some(Dialog::Entry(EntryForm::log(default, Utc::now())));
        }
        ui.add_space(8.0);
    }

    fn running_controls(&mut self, ui: &mut Ui, running: &Entry) {
        let secs = running.duration_secs(Utc::now());
        ui.label(RichText::new(format_clock(secs)).monospace().size(26.0));
        ui.vertical(|ui| {
            ui.label(RichText::new(&running.task).strong());
            ui.weak(&running.project_name);
        });
        ui.add_space(12.0);
        let pause = ui
            .button(RichText::new("Pause").size(16.0))
            .on_hover_text("Log this session and keep the task ready to resume");
        if pause.clicked() {
            self.stop_timer(false);
        }
        let stop = ui
            .button(RichText::new("■ Stop").size(16.0))
            .on_hover_text("Log this session and write notes");
        if stop.clicked() {
            self.stop_timer(true);
        }
    }

    fn idle_controls(&mut self, ui: &mut Ui) {
        const START_WIDTH: f32 = 90.0;
        if let Some(last) = &self.last_finished {
            let resume = ui.button("▶ Resume").on_hover_text(format!(
                "Continue \"{}\" · {}",
                last.task, last.project_name
            ));
            if resume.clicked()
                && let Err(e) = self.resume_last()
            {
                self.error(e);
            }
            ui.separator();
        }
        let active: Vec<Project> = self.projects.iter().filter(|p| p.active).cloned().collect();
        project_picker(ui, "timer_project", &active, &mut self.timer_project);
        let task_width = (ui.available_width() - START_WIDTH).clamp(120.0, 360.0);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.timer_task)
                .hint_text("What are you working on?")
                .desired_width(task_width),
        );
        if std::mem::take(&mut self.focus_task) {
            resp.request_focus();
        }
        let submitted = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let can_start = self.timer_project.is_some() && !self.timer_task.trim().is_empty();
        let start = ui.add_enabled(
            can_start,
            egui::Button::new(RichText::new("▶ Start").size(16.0)),
        );
        let start = if self.menubar.is_some() {
            start.on_hover_text(format!(
                "Tip: {} starts/stops the timer from any app",
                menubar::SHORTCUT_TEXT
            ))
        } else {
            start
        };
        if start.clicked() || (submitted && can_start) {
            self.start_timer();
        }
    }

    fn history(&mut self, ui: &mut Ui) {
        let now = Utc::now();
        let visible: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| self.project_filter.is_none_or(|p| e.project_id == p))
            .collect();
        let total: i64 = visible.iter().map(|e| e.duration_secs(now)).sum();

        let mut period = self.period;
        ui.horizontal(|ui| {
            for p in Period::ALL {
                ui.selectable_value(&mut period, p, p.label());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format_duration(total)).strong());
                ui.weak("Total");
            });
        });
        if period != self.period {
            self.period = period;
            self.reload();
            return;
        }
        ui.separator();

        if visible.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak(if self.projects.is_empty() {
                    "Create a project on the left, then start a timer."
                } else {
                    "No entries in this period. Start a timer or log a past entry."
                });
            });
            return;
        }

        let action = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                entries::list(ui, &visible, now, &mut self.md_cache)
            })
            .inner;
        match action {
            RowAction::None => {}
            RowAction::Copy { markdown, what } => self.copy(ui, markdown, what),
            RowAction::Edit(id) => self.open_editor(id),
            RowAction::Delete(id) => {
                if let Some(e) = self.find_entry(id) {
                    let label = format!("{} — {}", e.task, e.project_name);
                    self.dialog = Some(Dialog::ConfirmDelete { id, label });
                }
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if let Some(t) = &mut self.toast {
            let shown_at = *t.shown_at.get_or_insert(now);
            if now - shown_at > t.ttl() {
                self.toast = None;
            }
        }
        let notion = self.notion.status();
        egui::containers::Sides::new()
            .shrink_left()
            .truncate()
            .show(
                ui,
                |ui| match &self.toast {
                    Some(t) if t.is_error => {
                        ui.colored_label(ui.visuals().error_fg_color, &t.text);
                    }
                    Some(t) => {
                        ui.label(&t.text);
                    }
                    None => {
                        ui.weak("Ready");
                    }
                },
                |ui| match notion {
                    SyncStatus::NotConnected => {
                        ui.weak("Notion: not connected");
                    }
                    SyncStatus::Syncing => {
                        ui.weak("Notion: syncing…");
                    }
                    SyncStatus::UpToDate => {
                        ui.weak("Notion: up to date ✓");
                    }
                    SyncStatus::Pending(n) => {
                        ui.weak(format!("Notion: {n} waiting"));
                    }
                    SyncStatus::Error(e) => {
                        ui.colored_label(ui.visuals().warn_fg_color, "Notion: sync problem")
                            .on_hover_text(e);
                    }
                },
            );
    }
}

impl eframe::App for App {
    /// Runs every frame, and also while the window is hidden in the menu bar.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_menubar(ctx);
        if self.notion.tick(&mut self.store) {
            self.reload();
        }
        if let Some(wait) = self.notion.next_wakeup() {
            ctx.request_repaint_after(wait);
        }

        // Tick the clock (window and menu bar) while a timer runs;
        // otherwise only wake to expire a toast.
        if self.running.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        } else if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // With a menu bar item, closing the window hides it so the timer stays
        // visible up top; Quit (menu bar or ⌘Q) actually exits.
        let close_requested = ui.input(|i| i.viewport().close_requested());
        if close_requested && self.menubar.is_some() && !self.quitting {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("projects")
            .resizable(false)
            .exact_size(230.0)
            .show(ui, |ui| self.projects_panel(ui));
        egui::Panel::top("timer").show(ui, |ui| self.timer_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| self.history(ui));

        if let Some(dialog) = &mut self.dialog {
            let action = dialog.show(ui, &self.projects, &mut self.md_cache);
            self.apply_dialog_action(ui, action);
        }
    }
}

fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// Project dropdown shared by the timer bar and the entry form.
fn project_picker(ui: &mut Ui, id: &str, projects: &[Project], selected: &mut Option<ProjectId>) {
    let current = selected
        .and_then(|id| projects.iter().find(|p| p.id == id))
        .map_or("Choose project", |p| p.name.as_str());
    egui::ComboBox::from_id_salt(id)
        .selected_text(current)
        .width(180.0)
        .show_ui(ui, |ui| {
            for p in projects {
                ui.selectable_value(selected, Some(p.id), &p.name);
            }
        });
}
