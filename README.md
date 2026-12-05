# Hours Tracker

A small, fast desktop app for tracking hours per project and task, written in Rust.

- **Projects**: add them in the sidebar, click one to filter the history.
- **Timer**: pick a project, type a task, press **Start** (or Enter). **Stop** opens a notes editor.
- **Markdown notes**: Write/Preview tabs. Headings, lists, bold, code, links.
- **Copy**: every entry (and every day) has a **Copy** button that puts clean Markdown on the
  clipboard, ready to paste into Notion, Obsidian, Apple Notes, Slack, and so on.
- **Log past entries**: **+ Log past entry** lets you add work you forgot to time. Overnight work is supported by setting the end date.
- **Edit/Delete** any finished entry. A running timer survives quitting the app.

## Menu bar timer and global shortcut (macOS)

- The menu bar shows **⏱ 0:47:12** while a timer runs, or **⏱** when idle. Click it to stop the
  timer, resume your last task, show the window, or quit.
- **⌃⌥T** (Control-Option-T) works from any app:
  - if a timer is running, it stops it and opens the notes editor;
  - otherwise it resumes your most recent task;
  - if you've never tracked anything, it opens the window ready for a task name.
- Closing the window hides it; the menu bar timer keeps going. Use **Quit** in the menu bar (or ⌘Q) to exit.
- If another app already uses ⌃⌥T, the status bar says so and the rest still works.

Example of what **Copy** produces:

```markdown
### Write API spec
**Project:** Client Portal · **Date:** Sat 5 Dec 2026 · **Time:** 15:34 – 16:21 · **Duration:** 47m

## Summary
- Drafted **endpoints**
- Next: review with team
```

## Run it on your Mac

You need Rust: <https://rustup.rs>.

```bash
cargo run --release
```

### Build a proper `.app`

```bash
./scripts/bundle-macos.sh
```

```bash
cp -R "dist/Hours Tracker.app" /Applications/
```

Pass `--universal` to build one app that runs on both Apple Silicon and Intel Macs.
The app is ad-hoc signed. If macOS still blocks it the first time, right-click the app and choose **Open**.

## Where your data lives

A single SQLite file:

```
~/Library/Application Support/com.hours-tracker.Hours-Tracker/hours.sqlite3
```

Back it up by copying that file. To use a different file (for example, for testing), set
`HOURS_TRACKER_DB=/path/to/file.sqlite3`.

## Development

```bash
cargo test
```

```bash
cargo clippy --all-targets
```

| Module | Responsibility |
| --- | --- |
| `src/model.rs` | Domain types and input validation |
| `src/store.rs` | SQLite schema, migrations, and queries |
| `src/timefmt.rs` | Duration formatting and parsing of local date/time input |
| `src/export.rs` | Markdown produced by the Copy buttons |
| `src/ui/` | egui window: sidebar, timer bar, history list, dialogs |
| `src/menubar/` | Menu bar item and global shortcut (`macos.rs`); shared, tested display logic in `mod.rs` |

Schema changes go in `MIGRATIONS` in `src/store.rs`. Always append a new migration and never edit
an existing one. Each migration runs once, in a transaction, tracked by `PRAGMA user_version`.
