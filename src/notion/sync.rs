//! Background Notion sync.
//!
//! The UI thread owns the database. On each frame it calls [`NotionSync::tick`],
//! which applies finished network work to the store and, when due, hands the
//! worker thread a snapshot of what to send. The worker only talks HTTP, so the
//! SQLite connection never crosses threads and the window never blocks.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;

use super::api::{ApiError, Client};
use super::{
    EntryJob, PROJECTS_DATA_SOURCE, RemoteProject, TIME_LOG_DATA_SOURCE, entry_properties,
};
use crate::store::Store;

/// Entries/trash pages sent per round; keeps rounds short and rate-limit friendly.
const BATCH: usize = 20;
/// Notion allows ~3 requests/second on average.
const REQUEST_GAP: Duration = Duration::from_millis(350);
/// Safety-net retry for anything still pending.
const PUSH_INTERVAL: Duration = Duration::from_secs(60);
const PROJECTS_INTERVAL: Duration = Duration::from_secs(10 * 60);
const ERROR_BACKOFF: Duration = Duration::from_secs(2 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    NotConnected,
    Syncing,
    UpToDate,
    Pending(i64),
    Error(String),
}

enum Request {
    SetToken(Option<String>),
    FetchProjects,
    Push {
        entries: Vec<EntryJob>,
        trash: Vec<String>,
    },
}

enum Response {
    Projects(Result<Vec<RemoteProject>, ApiError>),
    Pushed {
        entries: Vec<(EntryJob, Result<String, ApiError>)>,
        trashed: Vec<String>,
        /// Set when the round stopped early (auth, rate limit, network).
        stopped: Option<ApiError>,
    },
}

pub struct NotionSync {
    to_worker: Sender<Request>,
    from_worker: Receiver<Response>,
    connected: bool,
    push_in_flight: bool,
    projects_in_flight: bool,
    next_push: Instant,
    next_projects: Instant,
    /// Set by a 401: wait for a new token instead of retrying.
    auth_failed: bool,
    last_error: Option<String>,
    pending: i64,
}

impl NotionSync {
    pub fn start(ctx: &egui::Context, token: Option<String>) -> Self {
        let (to_worker, worker_rx) = mpsc::channel();
        let (worker_tx, from_worker) = mpsc::channel();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("notion-sync".into())
            .spawn(move || worker(worker_rx, worker_tx, ctx))
            .expect("spawning the Notion sync thread");
        let mut sync = Self {
            to_worker,
            from_worker,
            connected: false,
            push_in_flight: false,
            projects_in_flight: false,
            next_push: Instant::now(),
            next_projects: Instant::now(),
            auth_failed: false,
            last_error: None,
            pending: 0,
        };
        sync.set_token(token);
        sync
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn set_token(&mut self, token: Option<String>) {
        self.connected = token.is_some();
        self.auth_failed = false;
        self.last_error = None;
        let _ = self.to_worker.send(Request::SetToken(token));
        self.nudge();
        self.refresh_projects();
    }

    /// Something changed locally: push it on the next tick.
    pub fn nudge(&mut self) {
        self.next_push = Instant::now();
    }

    pub fn refresh_projects(&mut self) {
        self.next_projects = Instant::now();
    }

    pub fn status(&self) -> SyncStatus {
        if !self.connected {
            SyncStatus::NotConnected
        } else if let Some(e) = &self.last_error {
            SyncStatus::Error(e.clone())
        } else if self.push_in_flight || self.projects_in_flight {
            SyncStatus::Syncing
        } else if self.pending > 0 {
            SyncStatus::Pending(self.pending)
        } else {
            SyncStatus::UpToDate
        }
    }

    /// How long the UI may sleep before the next tick is needed.
    pub fn next_wakeup(&self) -> Option<Duration> {
        if !self.connected || self.auth_failed {
            return None;
        }
        let now = Instant::now();
        let due = self.next_push.min(self.next_projects);
        Some(
            due.saturating_duration_since(now)
                .max(Duration::from_millis(200)),
        )
    }

    /// Applies worker results and starts due work. Returns true when the
    /// project list changed, so the caller can reload what it shows.
    pub fn tick(&mut self, store: &mut Store) -> bool {
        let mut projects_changed = false;
        while let Ok(response) = self.from_worker.try_recv() {
            match response {
                Response::Projects(result) => {
                    self.projects_in_flight = false;
                    projects_changed |= self.apply_projects(store, result);
                }
                Response::Pushed {
                    entries,
                    trashed,
                    stopped,
                } => {
                    self.push_in_flight = false;
                    self.apply_push(store, entries, trashed, stopped);
                }
            }
        }
        if !self.connected || self.auth_failed {
            return projects_changed;
        }
        let now = Instant::now();
        if !self.projects_in_flight && now >= self.next_projects {
            self.next_projects = now + PROJECTS_INTERVAL;
            self.projects_in_flight = self.to_worker.send(Request::FetchProjects).is_ok();
        }
        if !self.push_in_flight && now >= self.next_push {
            self.next_push = now + PUSH_INTERVAL;
            self.start_push(store);
        }
        projects_changed
    }

    fn start_push(&mut self, store: &Store) {
        let work = (|| -> anyhow::Result<_> {
            Ok((
                store.unsynced_entries(BATCH)?,
                store.pending_trash(BATCH)?,
                store.unsynced_count()?,
            ))
        })();
        match work {
            Ok((entries, trash, pending)) => {
                self.pending = pending;
                if entries.is_empty() && trash.is_empty() {
                    return;
                }
                self.push_in_flight = self
                    .to_worker
                    .send(Request::Push { entries, trash })
                    .is_ok();
            }
            Err(e) => self.last_error = Some(format!("Couldn't read pending entries: {e:#}")),
        }
    }

    fn apply_projects(
        &mut self,
        store: &mut Store,
        result: Result<Vec<RemoteProject>, ApiError>,
    ) -> bool {
        match result {
            Ok(projects) => match store.sync_projects(&projects) {
                Ok(()) => {
                    self.clear_error();
                    true
                }
                Err(e) => {
                    self.last_error = Some(format!("Couldn't save Notion projects: {e:#}"));
                    false
                }
            },
            Err(e) => {
                self.record_failure(&e);
                self.next_projects = Instant::now() + self.backoff(&e);
                false
            }
        }
    }

    fn apply_push(
        &mut self,
        store: &mut Store,
        entries: Vec<(EntryJob, Result<String, ApiError>)>,
        trashed: Vec<String>,
        stopped: Option<ApiError>,
    ) {
        let mut failure: Option<ApiError> = stopped;
        let mut store_error = None;
        let mut progressed = !trashed.is_empty();
        for (job, result) in entries {
            let outcome = match result {
                Ok(page_id) => {
                    progressed = true;
                    store.mark_synced(job.entry.id, job.rev, &page_id)
                }
                // The page was deleted in Notion: recreate it next round.
                Err(ApiError::NotFound(_)) if job.page_id.is_some() => {
                    self.next_push = Instant::now();
                    store.forget_page(job.entry.id)
                }
                Err(e) => {
                    failure.get_or_insert(e);
                    Ok(())
                }
            };
            if let Err(e) = outcome {
                store_error = Some(e);
            }
        }
        for page_id in trashed {
            if let Err(e) = store.trash_done(&page_id) {
                store_error = Some(e);
            }
        }
        self.pending = store.unsynced_count().unwrap_or(self.pending);

        if let Some(e) = store_error {
            self.last_error = Some(format!("Couldn't record sync progress: {e:#}"));
        } else if let Some(e) = failure {
            self.record_failure(&e);
            self.next_push = Instant::now() + self.backoff(&e);
        } else {
            self.clear_error();
            // More than one batch waiting: keep going (only while making progress,
            // so a page Notion keeps refusing can't cause a tight loop).
            if self.pending > 0 && progressed {
                self.next_push = Instant::now();
            }
        }
    }

    fn record_failure(&mut self, e: &ApiError) {
        if *e == ApiError::Unauthorized {
            self.auth_failed = true;
        }
        if !matches!(e, ApiError::RateLimited { .. }) {
            self.last_error = Some(e.to_string());
        }
    }

    fn clear_error(&mut self) {
        self.last_error = None;
    }

    fn backoff(&self, e: &ApiError) -> Duration {
        match e {
            ApiError::RateLimited { retry_after } => *retry_after,
            _ => ERROR_BACKOFF,
        }
    }
}

// ---- Worker thread -----------------------------------------------------

fn worker(requests: Receiver<Request>, responses: Sender<Response>, ctx: egui::Context) {
    let mut client: Option<Client> = None;
    // Ends when the app drops its sender (on quit).
    while let Ok(request) = requests.recv() {
        let response = match request {
            Request::SetToken(token) => {
                client = token.as_deref().map(Client::new);
                continue;
            }
            Request::FetchProjects => Response::Projects(match &client {
                Some(c) => c.tracked_projects(PROJECTS_DATA_SOURCE),
                None => Err(ApiError::Unauthorized),
            }),
            Request::Push { entries, trash } => match &client {
                Some(c) => push(c, entries, trash),
                None => Response::Pushed {
                    entries: Vec::new(),
                    trashed: Vec::new(),
                    stopped: Some(ApiError::Unauthorized),
                },
            },
        };
        if responses.send(response).is_err() {
            return;
        }
        // Wake the UI so it applies the result even while the window is hidden.
        ctx.request_repaint();
    }
}

/// Errors that affect every request, not just one entry.
fn stops_round(e: &ApiError) -> bool {
    matches!(
        e,
        ApiError::Unauthorized | ApiError::RateLimited { .. } | ApiError::Transient(_)
    )
}

fn push(client: &Client, entries: Vec<EntryJob>, trash: Vec<String>) -> Response {
    let mut done = Vec::with_capacity(entries.len());
    let mut trashed = Vec::new();
    for job in entries {
        let props = entry_properties(&job, &Local);
        let result = match &job.page_id {
            Some(id) => client.update_page(id, &props).map(|()| id.clone()),
            None => client.create_page(TIME_LOG_DATA_SOURCE, &props),
        };
        thread::sleep(REQUEST_GAP);
        if let Err(e) = &result
            && stops_round(e)
        {
            let stopped = Some(e.clone());
            return Response::Pushed {
                entries: done,
                trashed,
                stopped,
            };
        }
        done.push((job, result));
    }
    for page_id in trash {
        let result = client.trash_page(&page_id);
        thread::sleep(REQUEST_GAP);
        match result {
            Ok(()) => trashed.push(page_id),
            Err(e) if stops_round(&e) => {
                return Response::Pushed {
                    entries: done,
                    trashed,
                    stopped: Some(e),
                };
            }
            // Refused for this page only: keep it queued and try the rest.
            Err(_) => {}
        }
    }
    Response::Pushed {
        entries: done,
        trashed,
        stopped: None,
    }
}
