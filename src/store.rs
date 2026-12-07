//! SQLite persistence. All timestamps are stored as UTC unix seconds.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::model::{Entry, EntryId, Project, ProjectId};
use crate::notion::{EntryJob, RemoteProject};

/// Ordered schema migrations; `PRAGMA user_version` records how many have run.
/// Never edit an existing entry: append a new one instead.
const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE projects (
        id         INTEGER PRIMARY KEY,
        name       TEXT    NOT NULL UNIQUE COLLATE NOCASE,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE entries (
        id         INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
        task       TEXT    NOT NULL,
        started_at INTEGER NOT NULL,
        ended_at   INTEGER,
        notes      TEXT    NOT NULL DEFAULT '',
        CHECK (ended_at IS NULL OR ended_at >= started_at)
    );
    CREATE INDEX idx_entries_started_at ON entries(started_at);
    -- At most one running timer at any time.
    CREATE UNIQUE INDEX idx_entries_single_running ON entries((ended_at IS NULL))
        WHERE ended_at IS NULL;
"#,
    r#"
    -- Notion sync. Projects can mirror a Notion "Projects" page; inactive ones
    -- (no longer Active/Recurring in Notion) stay for history but can't be timed.
    ALTER TABLE projects ADD COLUMN notion_id TEXT;
    ALTER TABLE projects ADD COLUMN active INTEGER NOT NULL DEFAULT 1;
    CREATE UNIQUE INDEX idx_projects_notion_id ON projects(notion_id)
        WHERE notion_id IS NOT NULL;
    -- `rev` is bumped on every change; Notion is up to date when synced_rev = rev.
    -- Entries that existed before this migration start in sync (not uploaded).
    ALTER TABLE entries ADD COLUMN notion_page_id TEXT;
    ALTER TABLE entries ADD COLUMN rev INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE entries ADD COLUMN synced_rev INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX idx_entries_unsynced ON entries(id) WHERE rev > synced_rev;
    -- Notion pages of deleted entries, waiting to be moved to Notion's trash.
    CREATE TABLE notion_trash (page_id TEXT PRIMARY KEY);
"#,
];

const ENTRY_SELECT: &str = "
    SELECT e.id, e.project_id, p.name, e.task, e.started_at, e.ended_at, e.notes
    FROM entries e JOIN projects p ON p.id = e.project_id";

/// Fields the user can set on a finished entry (manual log or edit).
#[derive(Debug, Clone)]
pub struct EntryInput {
    pub project_id: ProjectId,
    pub task: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub notes: String,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating data folder {}", dir.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let mut store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let current: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        let current = usize::try_from(current).context("invalid schema version")?;
        if current > MIGRATIONS.len() {
            bail!(
                "database was created by a newer version of the app (schema {current}); please update"
            );
        }
        let tx = self.conn.transaction()?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            tx.execute_batch(sql)
                .with_context(|| format!("running migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", i64::try_from(i + 1)?)?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- Projects --------------------------------------------------------

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, notion_id, active FROM projects ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                name: r.get(1)?,
                notion_id: r.get(2)?,
                active: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// `name` must already be validated with [`crate::model::validate_name`].
    pub fn add_project(&self, name: &str) -> Result<Project> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE name = ?1)",
            [name],
            |r| r.get(0),
        )?;
        if exists {
            bail!("A project called \"{name}\" already exists.");
        }
        self.conn.execute(
            "INSERT INTO projects (name, created_at) VALUES (?1, ?2)",
            params![name, Utc::now().timestamp()],
        )?;
        Ok(Project {
            id: self.conn.last_insert_rowid(),
            name: name.to_owned(),
            notion_id: None,
            active: true,
        })
    }

    /// Deletes a project only if it has no entries, so history is never lost.
    pub fn delete_project(&self, id: ProjectId) -> Result<()> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE project_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        if count > 0 {
            bail!("This project has {count} entries. Delete them first.");
        }
        self.conn
            .execute("DELETE FROM projects WHERE id = ?1", [id])?;
        Ok(())
    }

    // ---- Timer -----------------------------------------------------------

    pub fn running_entry(&self) -> Result<Option<Entry>> {
        let sql = format!("{ENTRY_SELECT} WHERE e.ended_at IS NULL");
        Ok(self.conn.query_row(&sql, [], entry_from_row).optional()?)
    }

    /// The most recently started finished entry: what "Resume" restarts.
    pub fn last_finished_entry(&self) -> Result<Option<Entry>> {
        let sql = format!(
            "{ENTRY_SELECT} WHERE e.ended_at IS NOT NULL ORDER BY e.started_at DESC, e.id DESC LIMIT 1"
        );
        Ok(self.conn.query_row(&sql, [], entry_from_row).optional()?)
    }

    pub fn start_timer(
        &self,
        project_id: ProjectId,
        task: &str,
        now: DateTime<Utc>,
    ) -> Result<Entry> {
        if self.running_entry()?.is_some() {
            bail!("A timer is already running. Stop it first.");
        }
        self.conn.execute(
            "INSERT INTO entries (project_id, task, started_at, rev) VALUES (?1, ?2, ?3, 1)",
            params![project_id, task, now.timestamp()],
        )?;
        self.entry(self.conn.last_insert_rowid())
    }

    pub fn stop_timer(&self, id: EntryId, now: DateTime<Utc>) -> Result<Entry> {
        // MAX() guards against the system clock moving backwards while running.
        let changed = self.conn.execute(
            "UPDATE entries SET ended_at = MAX(started_at, ?2), rev = rev + 1
             WHERE id = ?1 AND ended_at IS NULL",
            params![id, now.timestamp()],
        )?;
        if changed == 0 {
            bail!("That timer isn't running anymore.");
        }
        self.entry(id)
    }

    // ---- Entries ---------------------------------------------------------

    pub fn entry(&self, id: EntryId) -> Result<Entry> {
        let sql = format!("{ENTRY_SELECT} WHERE e.id = ?1");
        self.conn
            .query_row(&sql, [id], entry_from_row)
            .optional()?
            .ok_or_else(|| anyhow!("Entry not found."))
    }

    /// Entries that started at or after `since` (all if `None`), newest first.
    pub fn list_entries(&self, since: Option<DateTime<Utc>>) -> Result<Vec<Entry>> {
        let sql = format!(
            "{ENTRY_SELECT} WHERE e.started_at >= ?1 ORDER BY e.started_at DESC, e.id DESC"
        );
        let since = since.map_or(i64::MIN, |t| t.timestamp());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([since], entry_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_entry(&self, input: &EntryInput) -> Result<Entry> {
        check_range(input)?;
        self.conn.execute(
            "INSERT INTO entries (project_id, task, started_at, ended_at, notes, rev)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params![
                input.project_id,
                input.task,
                input.started_at.timestamp(),
                input.ended_at.timestamp(),
                input.notes
            ],
        )?;
        self.entry(self.conn.last_insert_rowid())
    }

    /// Updates a finished entry. Running entries are edited via notes only.
    pub fn update_entry(&self, id: EntryId, input: &EntryInput) -> Result<Entry> {
        check_range(input)?;
        let changed = self.conn.execute(
            "UPDATE entries SET project_id = ?2, task = ?3, started_at = ?4, ended_at = ?5, notes = ?6,
                                rev = rev + 1
             WHERE id = ?1 AND ended_at IS NOT NULL",
            params![
                id,
                input.project_id,
                input.task,
                input.started_at.timestamp(),
                input.ended_at.timestamp(),
                input.notes
            ],
        )?;
        if changed == 0 {
            bail!("Entry not found, or its timer is still running.");
        }
        self.entry(id)
    }

    pub fn update_notes(&self, id: EntryId, notes: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE entries SET notes = ?2, rev = rev + 1 WHERE id = ?1",
            params![id, notes],
        )?;
        if changed == 0 {
            bail!("Entry not found.");
        }
        Ok(())
    }

    /// Deletes an entry; if it was logged to Notion, queues that page for the trash.
    pub fn delete_entry(&mut self, id: EntryId) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO notion_trash (page_id)
             SELECT notion_page_id FROM entries WHERE id = ?1 AND notion_page_id IS NOT NULL",
            [id],
        )?;
        tx.execute("DELETE FROM entries WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    // ---- Notion sync -----------------------------------------------------

    /// Mirrors the Notion project list: links/renames/inserts each one and
    /// deactivates every other project, so the timer only offers Notion's.
    /// Existing rows are never deleted, so history keeps its project names.
    pub fn sync_projects(&mut self, remote: &[RemoteProject]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE projects SET active = 0", [])?;
        for p in remote {
            let by_notion: Option<ProjectId> = tx
                .query_row(
                    "SELECT id FROM projects WHERE notion_id = ?1",
                    [&p.notion_id],
                    |r| r.get(0),
                )
                .optional()?;
            // A local project with the same name is adopted rather than duplicated.
            let id = match by_notion {
                Some(id) => Some(id),
                None => tx
                    .query_row(
                        "SELECT id FROM projects WHERE name = ?1 AND notion_id IS NULL",
                        [&p.name],
                        |r| r.get(0),
                    )
                    .optional()?,
            };
            let name = unique_project_name(&tx, &p.name, id)?;
            match id {
                Some(id) => tx.execute(
                    "UPDATE projects SET name = ?2, notion_id = ?3, active = 1 WHERE id = ?1",
                    params![id, name, p.notion_id],
                )?,
                None => tx.execute(
                    "INSERT INTO projects (name, created_at, notion_id, active) VALUES (?1, ?2, ?3, 1)",
                    params![name, Utc::now().timestamp(), p.notion_id],
                )?,
            };
        }
        tx.commit()?;
        Ok(())
    }

    /// Finished entries whose latest change hasn't reached Notion, oldest first.
    pub fn unsynced_entries(&self, limit: usize) -> Result<Vec<EntryJob>> {
        let sql = format!(
            "SELECT e.id, e.project_id, p.name, e.task, e.started_at, e.ended_at, e.notes,
                    e.rev, e.notion_page_id, p.notion_id
             FROM entries e JOIN projects p ON p.id = e.project_id
             WHERE e.ended_at IS NOT NULL AND e.rev > e.synced_rev
             ORDER BY e.started_at, e.id LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(EntryJob {
                entry: entry_from_row(r)?,
                rev: r.get(7)?,
                page_id: r.get(8)?,
                project_page_id: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn unsynced_count(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM entries WHERE ended_at IS NOT NULL AND rev > synced_rev)
                  + (SELECT COUNT(*) FROM notion_trash)",
            [],
            |r| r.get(0),
        )?)
    }

    /// Records that `rev` of an entry now lives on Notion page `page_id`.
    /// If the entry was deleted while uploading, the new page is trashed instead.
    pub fn mark_synced(&self, id: EntryId, rev: i64, page_id: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE entries SET synced_rev = MAX(synced_rev, ?2), notion_page_id = ?3 WHERE id = ?1",
            params![id, rev, page_id],
        )?;
        if changed == 0 {
            self.conn.execute(
                "INSERT OR IGNORE INTO notion_trash (page_id) VALUES (?1)",
                [page_id],
            )?;
        }
        Ok(())
    }

    /// The entry's Notion page is gone; the next sync creates a fresh one.
    pub fn forget_page(&self, id: EntryId) -> Result<()> {
        self.conn.execute(
            "UPDATE entries SET notion_page_id = NULL WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    pub fn pending_trash(&self, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT page_id FROM notion_trash LIMIT {limit}"))?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn trash_done(&self, page_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM notion_trash WHERE page_id = ?1", [page_id])?;
        Ok(())
    }
}

/// `base`, or `base (2)`, `base (3)`… whichever no other project uses.
fn unique_project_name(conn: &Connection, base: &str, except: Option<ProjectId>) -> Result<String> {
    let taken = |name: &str| -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE name = ?1 AND id IS NOT ?2)",
            params![name, except],
            |r| r.get(0),
        )?)
    };
    let mut name = base.to_owned();
    let mut n = 2;
    while taken(&name)? {
        name = format!("{base} ({n})");
        n += 1;
    }
    Ok(name)
}

fn check_range(input: &EntryInput) -> Result<()> {
    if input.ended_at <= input.started_at {
        bail!("End time must be after start time.");
    }
    Ok(())
}

fn entry_from_row(r: &Row<'_>) -> rusqlite::Result<Entry> {
    let ts = |idx: usize, secs: i64| {
        DateTime::from_timestamp(secs, 0).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                idx,
                rusqlite::types::Type::Integer,
                format!("timestamp out of range: {secs}").into(),
            )
        })
    };
    Ok(Entry {
        id: r.get(0)?,
        project_id: r.get(1)?,
        project_name: r.get(2)?,
        task: r.get(3)?,
        started_at: ts(4, r.get(4)?)?,
        ended_at: r.get::<_, Option<i64>>(5)?.map(|s| ts(5, s)).transpose()?,
        notes: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    fn input(project_id: ProjectId, start: i64, end: i64) -> EntryInput {
        EntryInput {
            project_id,
            task: "Task".into(),
            started_at: t(start),
            ended_at: t(end),
            notes: "- did a thing".into(),
        }
    }

    #[test]
    fn migrations_are_idempotent() {
        let mut store = Store::open_in_memory().unwrap();
        store.migrate().unwrap();
        let v: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
    }

    #[test]
    fn project_names_are_unique_case_insensitively() {
        let store = Store::open_in_memory().unwrap();
        store.add_project("Acme").unwrap();
        assert!(store.add_project("acme").is_err());
        store.add_project("beta").unwrap();
        let names: Vec<_> = store
            .list_projects()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["Acme", "beta"]);
    }

    #[test]
    fn timer_lifecycle() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let running = store.start_timer(p.id, "Write spec", t(1_000)).unwrap();
        assert!(running.is_running());
        assert_eq!(store.running_entry().unwrap().unwrap().id, running.id);
        assert!(store.start_timer(p.id, "Second", t(1_100)).is_err());

        let stopped = store.stop_timer(running.id, t(4_600)).unwrap();
        assert_eq!(stopped.duration_secs(t(0)), 3_600);
        assert!(store.running_entry().unwrap().is_none());
        assert!(store.stop_timer(running.id, t(5_000)).is_err());
    }

    #[test]
    fn last_finished_entry_skips_running_and_picks_latest() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.last_finished_entry().unwrap().is_none());
        let p = store.add_project("Acme").unwrap();
        store.add_entry(&input(p.id, 100, 200)).unwrap();
        let mut later = input(p.id, 300, 400);
        later.task = "Later".into();
        store.add_entry(&later).unwrap();
        store.start_timer(p.id, "Running", t(500)).unwrap();
        assert_eq!(store.last_finished_entry().unwrap().unwrap().task, "Later");
    }

    #[test]
    fn stop_never_ends_before_start() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let e = store.start_timer(p.id, "T", t(1_000)).unwrap();
        let stopped = store.stop_timer(e.id, t(900)).unwrap();
        assert_eq!(stopped.ended_at, Some(t(1_000)));
    }

    #[test]
    fn db_enforces_single_running_timer() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        store.start_timer(p.id, "A", t(1)).unwrap();
        let direct = store.conn.execute(
            "INSERT INTO entries (project_id, task, started_at) VALUES (?1, 'B', 2)",
            [p.id],
        );
        assert!(direct.is_err());
    }

    #[test]
    fn manual_entries_crud_and_listing() {
        let mut store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let old = store.add_entry(&input(p.id, 100, 200)).unwrap();
        let new = store.add_entry(&input(p.id, 1_000, 2_000)).unwrap();
        assert!(store.add_entry(&input(p.id, 500, 500)).is_err());

        let all = store.list_entries(None).unwrap();
        assert_eq!(
            all.iter().map(|e| e.id).collect::<Vec<_>>(),
            [new.id, old.id]
        );
        assert_eq!(store.list_entries(Some(t(500))).unwrap().len(), 1);

        let mut edit = input(p.id, 100, 400);
        edit.task = "Renamed".into();
        let updated = store.update_entry(old.id, &edit).unwrap();
        assert_eq!(updated.task, "Renamed");
        assert_eq!(updated.duration_secs(t(0)), 300);

        store.update_notes(new.id, "## Done").unwrap();
        assert_eq!(store.entry(new.id).unwrap().notes, "## Done");

        store.delete_entry(old.id).unwrap();
        assert!(store.entry(old.id).is_err());
    }

    #[test]
    fn cannot_edit_running_entry_times() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let e = store.start_timer(p.id, "T", t(1_000)).unwrap();
        assert!(store.update_entry(e.id, &input(p.id, 0, 10)).is_err());
        store.update_notes(e.id, "in progress").unwrap();
    }

    #[test]
    fn project_with_entries_cannot_be_deleted() {
        let store = Store::open_in_memory().unwrap();
        let used = store.add_project("Used").unwrap();
        let unused = store.add_project("Unused").unwrap();
        store.add_entry(&input(used.id, 1, 2)).unwrap();
        assert!(store.delete_project(used.id).is_err());
        store.delete_project(unused.id).unwrap();
        assert_eq!(store.list_projects().unwrap().len(), 1);
    }

    fn remote(id: &str, name: &str) -> RemoteProject {
        RemoteProject {
            notion_id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn entries_sync_only_when_finished_and_changed() {
        let mut store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let running = store.start_timer(p.id, "T", t(1_000)).unwrap();
        assert!(store.unsynced_entries(10).unwrap().is_empty());

        store.stop_timer(running.id, t(2_000)).unwrap();
        let jobs = store.unsynced_entries(10).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].page_id, None);
        let rev = jobs[0].rev;

        // A notes edit during the upload bumps rev, so it is sent again.
        store.update_notes(running.id, "later").unwrap();
        store.mark_synced(running.id, rev, "page-1").unwrap();
        let again = store.unsynced_entries(10).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].page_id.as_deref(), Some("page-1"));

        store
            .mark_synced(running.id, again[0].rev, "page-1")
            .unwrap();
        assert!(store.unsynced_entries(10).unwrap().is_empty());
        assert_eq!(store.unsynced_count().unwrap(), 0);

        // Deleting a logged entry queues its page for Notion's trash.
        store.delete_entry(running.id).unwrap();
        assert_eq!(store.pending_trash(10).unwrap(), ["page-1"]);
        store.trash_done("page-1").unwrap();
        assert_eq!(store.unsynced_count().unwrap(), 0);
    }

    #[test]
    fn page_created_for_deleted_entry_is_trashed() {
        let mut store = Store::open_in_memory().unwrap();
        let p = store.add_project("Acme").unwrap();
        let e = store.add_entry(&input(p.id, 1, 2)).unwrap();
        store.delete_entry(e.id).unwrap();
        assert!(store.pending_trash(10).unwrap().is_empty());
        store.mark_synced(e.id, 1, "orphan").unwrap();
        assert_eq!(store.pending_trash(10).unwrap(), ["orphan"]);
    }

    #[test]
    fn notion_projects_are_mirrored() {
        let mut store = Store::open_in_memory().unwrap();
        let local = store.add_project("Joe's Condo").unwrap();
        let other = store.add_project("Old stuff").unwrap();
        store.add_entry(&input(other.id, 1, 2)).unwrap();

        store
            .sync_projects(&[
                remote("n1", "joe's condo"),
                remote("n2", "OpsyOS"),
                remote("n3", "OpsyOS"),
            ])
            .unwrap();
        let projects = store.list_projects().unwrap();
        let find = |name: &str| projects.iter().find(|p| p.name == name).unwrap().clone();
        // Same-named local project is adopted, keeping its id and entries.
        let adopted = find("joe's condo");
        assert_eq!(adopted.id, local.id);
        assert_eq!(adopted.notion_id.as_deref(), Some("n1"));
        // Duplicate Notion names get a suffix instead of failing.
        assert!(find("OpsyOS").active);
        assert_eq!(find("OpsyOS (2)").notion_id.as_deref(), Some("n3"));
        // Local-only projects stay for history but can't be timed.
        assert!(!find("Old stuff").active);

        // Renamed in Notion, and n2 is no longer Active.
        store
            .sync_projects(&[remote("n1", "Joe Condo Site"), remote("n3", "OpsyOS")])
            .unwrap();
        let projects = store.list_projects().unwrap();
        let by_id = |id: &str| {
            projects
                .iter()
                .find(|p| p.notion_id.as_deref() == Some(id))
                .unwrap()
        };
        assert_eq!(by_id("n1").name, "Joe Condo Site");
        assert!(!by_id("n2").active);
        assert!(by_id("n3").active);
        assert_eq!(by_id("n3").name, "OpsyOS (2)");
    }

    #[test]
    fn upgrade_keeps_data_and_does_not_upload_history() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, created_at) VALUES (1, 'Acme', 0);
             INSERT INTO entries (project_id, task, started_at, ended_at, notes)
                 VALUES (1, 'Old', 10, 20, 'n');",
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let projects = store.list_projects().unwrap();
        assert!(projects[0].active && projects[0].notion_id.is_none());
        assert_eq!(store.list_entries(None).unwrap()[0].task, "Old");
        assert!(store.unsynced_entries(10).unwrap().is_empty());
    }
}
