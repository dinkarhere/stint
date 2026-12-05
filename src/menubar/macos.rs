//! Native macOS status item (menu bar) and global shortcut.
//!
//! Both must be created on the main thread while the event loop runs, which is
//! the case inside eframe's app-creation callback.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Context as _, Result};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use super::{Command, SHORTCUT_LABEL, View};

pub struct MenuBar {
    tray: TrayIcon,
    status: MenuItem,
    toggle: MenuItem,
    commands: Receiver<Command>,
    last_view: Option<View>,
    // Dropping the manager unregisters the shortcut, so keep it alive.
    _hotkeys: Option<GlobalHotKeyManager>,
}

impl MenuBar {
    /// Returns the menu bar plus a warning if only the shortcut failed
    /// (e.g. another app already owns it); the menu bar still works then.
    pub fn new(ctx: &egui::Context) -> Result<(Self, Option<String>)> {
        let status = MenuItem::new("Not tracking", false, None);
        let toggle = MenuItem::new("Start a timer…", true, None);
        let show = MenuItem::new("Show Hours Tracker", true, None);
        let hint = MenuItem::new(format!("{SHORTCUT_LABEL} toggles the timer"), false, None);
        let quit = MenuItem::new("Quit Hours Tracker", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &status,
            &PredefinedMenuItem::separator(),
            &toggle,
            &show,
            &hint,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .context("building menu bar menu")?;

        let tray = TrayIconBuilder::new()
            .with_title("⏱")
            .with_tooltip("Hours Tracker")
            .with_menu(Box::new(menu))
            .build()
            .context("creating menu bar item")?;

        let (tx, commands) = channel();

        // Handlers run on the main thread; forward the command and wake egui,
        // which may be idle or have its window hidden.
        let (toggle_id, show_id, quit_id) =
            (toggle.id().clone(), show.id().clone(), quit.id().clone());
        let menu_tx = tx.clone();
        let menu_ctx = ctx.clone();
        // muda takes an `Arc`'d handler (global-hotkey takes a plain closure).
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let command = if event.id == toggle_id {
                Command::Toggle
            } else if event.id == show_id {
                Command::ShowWindow
            } else if event.id == quit_id {
                Command::Quit
            } else {
                return;
            };
            send(&menu_tx, &menu_ctx, command);
        })));

        let (hotkeys, warning) = match register_shortcut(tx, ctx.clone()) {
            Ok(manager) => (Some(manager), None),
            Err(e) => (
                None,
                Some(format!(
                    "Global shortcut {SHORTCUT_LABEL} unavailable: {e:#}"
                )),
            ),
        };

        let bar = Self {
            tray,
            status,
            toggle,
            commands,
            last_view: None,
            _hotkeys: hotkeys,
        };
        Ok((bar, warning))
    }

    pub fn poll(&mut self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    pub fn update(&mut self, view: &View) {
        if self.last_view.as_ref() == Some(view) {
            return;
        }
        let old = self.last_view.replace(view.clone());
        if old.as_ref().map(|o| &o.title) != Some(&view.title) {
            self.tray.set_title(Some(&view.title));
        }
        if old.as_ref().map(|o| &o.status) != Some(&view.status) {
            self.status.set_text(&view.status);
        }
        if old.as_ref().map(|o| &o.toggle_label) != Some(&view.toggle_label) {
            self.toggle.set_text(&view.toggle_label);
        }
    }
}

fn send(tx: &Sender<Command>, ctx: &egui::Context, command: Command) {
    // A send error only means the app is shutting down.
    let _ = tx.send(command);
    ctx.request_repaint();
}

fn register_shortcut(tx: Sender<Command>, ctx: egui::Context) -> Result<GlobalHotKeyManager> {
    let manager = GlobalHotKeyManager::new().context("starting shortcut manager")?;
    let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyT);
    manager.register(hotkey).context("registering shortcut")?;
    let id = hotkey.id();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.id == id && event.state == HotKeyState::Pressed {
            send(&tx, &ctx, Command::Toggle);
        }
    }));
    Ok(manager)
}
