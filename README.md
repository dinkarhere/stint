# Stint

A small, fast Mac time tracker written in Rust: track hours per project and task, log every
session to Notion automatically, and keep Markdown notes for each one.

- **Projects**: come from your Notion **Projects** database (Active and Recurring ones), or add
  your own in the sidebar when Notion isn't connected. Click one to filter the history.
- **Timer**: pick a project, type a task, press **Start** (or Enter).
  - **Pause** ends the session and logs it; **▶ Resume** starts a new one on the same task.
  - **Stop** ends the session, logs it, and opens a notes editor.
- **Notion log**: every finished session becomes a row in the **Time Log** database, linked to
  its project, and each project's **Hours Logged** adds them up. See [Notion](#notion).
- **Markdown notes**: Write/Preview tabs. Headings, lists, bold, code, links.
- **Copy**: every entry (and every day) has a **Copy** button that puts clean Markdown on the
  clipboard, ready to paste into Notion, Obsidian, Apple Notes, Slack, and so on.
- **Log past entries**: **+ Log past entry** lets you add work you forgot to time. Overnight work is supported by setting the end date.
- **Edit/Delete** any finished entry. A running timer survives quitting the app.

## Menu bar timer and global shortcut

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

## Notion

Stint writes to two databases in your workspace (their IDs are set in `src/notion/mod.rs`):

| Database | What Stint does |
| --- | --- |
| **Projects** | Reads projects whose Status is **Active** or **Recurring** (refreshed every 10 minutes, or with **↻ Refresh**). |
| **Time Log** | Adds one row per session: **Task**, **Project** (link), **Date** (start → end), **Hours**, **Notes**, **Source** = STINT. |

**Projects → Hours Logged** sums the **Hours** of each project's Time Log rows.

One-time setup:

1. Go to <https://www.notion.so/profile/integrations>, create an **Internal** integration,
   and copy its secret (it starts with `ntn_`).
2. In Notion, open **Projects** → **•••** → **Connections**, and add the integration.
   Do the same for **Time Log**.
3. In Stint, click **Connect Notion…** and paste the secret.

The secret is stored in your Mac's **Keychain**, never in a file or in this repo.

How syncing behaves:

- Sessions are saved locally first. If you're offline or Notion is down, they wait, and the
  status bar shows **Notion: N waiting** until they're sent. Nothing is lost.
- Editing a session (notes, times, project) updates its Notion row. Deleting it moves the row
  to Notion's trash.
- A running timer isn't logged until you Pause or Stop it.
- Sessions recorded before you connected Notion are not uploaded.
- If a row is deleted in Notion, the next edit to that session creates it again.

## Install

1. Download the latest `Stint-<version>.dmg` from this repo's **Releases** page.
2. Open it and drag **Stint** onto **Applications**.
3. The first time, macOS blocks it because it isn't signed with a paid Apple Developer ID:
   - **macOS 15 (Sequoia) or later:** open Stint once, then go to System Settings →
     Privacy & Security, scroll down, and click **Open Anyway**.
   - **Older macOS:** right-click Stint in Applications → **Open** → **Open**.

   After that it opens normally. The app runs on both Apple Silicon and Intel Macs.

To start Stint automatically: System Settings → General → Login Items → add Stint.

## Build it yourself

You need Rust: <https://rustup.rs>.

```bash
./scripts/bundle-macos.sh
```

```bash
cp -R dist/Stint.app /Applications/
```

Add `--universal` for an Apple Silicon + Intel build and `--dmg` to also produce an installer.

## Releasing a new version

Releases are automatic. Bump `version` in `Cargo.toml` (e.g. `0.1.0` → `0.2.0`), run
`cargo build` so `Cargo.lock` picks up the new version, then commit both and push to `main`.

On every push to `main`, GitHub Actions checks whether that version has a GitHub Release yet.
If it doesn't, it builds the universal `.dmg` on a Mac runner and publishes release `v0.2.0`
with generated notes, which takes about 10 minutes. Pushes that don't change the version only run CI.
If a build fails, nothing is published and the next push to `main` retries.

## Where your data lives

A single SQLite file (plus the Notion secret in the Keychain, under `com.stint.Stint`):

```
~/Library/Application Support/com.stint.Stint/stint.sqlite3
```

Back it up by copying that file. To use a different file (for example, for testing), set
`STINT_DB=/path/to/file.sqlite3`.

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
