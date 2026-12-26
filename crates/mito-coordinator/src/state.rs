//! The coordinator's live state: devices, jobs, tokens, and the rules that
//! move jobs between states.
//!
//! Everything that changes state goes through [`Coordinator`]; it writes
//! through to SQLite and publishes an [`Event`] for every change.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow, bail};
use tokio::sync::{Notify, broadcast, mpsc};
use tracing::{info, warn};
use mito_proto::{
    BackendKind, ClusterSummary, CoordMsg, DeviceId, DeviceInfo, DeviceView, Event, ExitReason, Job, JobId, JobKind,
    JobSpec, JobState, LogChunk, PROTOCOL_VERSION, Resources, Role, Share, Stream, WorkerMsg, new_id, now_ms,
};

use crate::db::{Db, hash_token};

pub mod runs;
mod landing;
pub mod standby;
use crate::scheduler::{self, ActiveJob, Candidate};

#[derive(Clone, Debug)]
pub struct Config {
    /// SQLite file; `None` keeps everything in memory (tests).
    pub db_path: Option<PathBuf>,
    /// How long a job waits for its lost device before it is re-queued.
    pub orphan_grace_ms: i64,
    /// How often workers send telemetry.
    pub heartbeat_ms: u64,
    /// A connected worker silent this long is treated as gone.
    pub offline_after_ms: i64,
    /// Stored log bytes per job; output beyond this is dropped (counted).
    pub log_cap_bytes: usize,
    /// Fixed admin token (otherwise generated once and stored).
    pub admin_token: Option<String>,
    /// After a failed pairing attempt, further attempts within this long are
    /// refused without being checked.
    pub pair_throttle_ms: i64,
    /// This is a standby that took over from the main machine: it serves
    /// until the main machine takes its copy back (`POST /api/stepdown`).
    pub serving_as_standby: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            db_path: None,
            orphan_grace_ms: 30_000,
            heartbeat_ms: 2_000,
            offline_after_ms: 15_000,
            log_cap_bytes: 32 << 20,
            admin_token: None,
            pair_throttle_ms: 1_000,
            serving_as_standby: false,
        }
    }
}

struct Conn {
    id: u64,
    /// Who authenticated this connection: a token hash, or `ADMIN_OWNER`.
    owner: String,
    tx: mpsc::UnboundedSender<CoordMsg>,
}

struct DeviceEntry {
    info: DeviceInfo,
    resources: Resources,
    draining: bool,
    /// Hash of the token that first registered this device (or `admin`).
    owner: Option<String>,
    last_seen_ms: i64,
    connected_ms: Option<i64>,
    conn: Option<Conn>,
}

struct JobEntry {
    job: Job,
    placed_ms: i64,
    orphaned_ms: Option<i64>,
    cancel_requested: bool,
    avoid: Option<(DeviceId, i64)>,
    log_bytes: usize,
    next_seq: u64,
    log_truncated: bool,
    /// Stdout after the last newline, so an event split across chunks is parsed whole.
    line_buf: String,
    activity_saved_ms: i64,
    /// A private job's output, held only while it runs.
    private_log: Vec<LogChunk>,
}

/// Longest partial stdout line kept while waiting for its newline.
const LINE_BUF_CAP: usize = 1 << 20;

impl JobEntry {
    fn new(job: Job) -> JobEntry {
        JobEntry {
            job,
            placed_ms: 0,
            orphaned_ms: None,
            cancel_requested: false,
            avoid: None,
            log_bytes: 0,
            next_seq: 0,
            log_truncated: false,
            line_buf: String::new(),
            activity_saved_ms: 0,
            private_log: Vec::new(),
        }
    }

    /// Feed a stdout chunk to the activity tracker; true when the job's
    /// activity should be saved and announced (at most once a second unless done).
    fn track_activity(&mut self, data: &str, now: i64) -> bool {
        self.line_buf.push_str(data);
        let Some(end) = self.line_buf.rfind('\n') else {
            if self.line_buf.len() > LINE_BUF_CAP {
                self.line_buf.clear();
            }
            return false;
        };
        let complete: String = self.line_buf.drain(..=end).collect();
        if self.line_buf.len() > LINE_BUF_CAP {
            self.line_buf.clear();
        }
        let mut a = self.job.activity.clone().unwrap_or_default();
        let mut changed = false;
        let mut captured = false;
        for line in complete.lines() {
            changed |= crate::activity::apply(&mut a, line, now);
            captured |= crate::activity::capture(&mut self.job, line);
        }
        if !changed && !captured {
            return false;
        }
        let done = a.done;
        if changed {
            self.job.activity = Some(a);
        }
        // The session id and summary are what a continuation needs: never delay them.
        if captured || done || now - self.activity_saved_ms >= 1000 {
            self.activity_saved_ms = now;
            return true;
        }
        false
    }
}

struct Inner {
    devices: HashMap<DeviceId, DeviceEntry>,
    jobs: HashMap<JobId, JobEntry>,
    /// Keyed by the SHA-256 of the token.
    tokens: HashMap<String, TokenRec>,
    pairing: Option<Pairing>,
    last_pair_failure_ms: i64,
}

struct TokenRec {
    name: String,
    role: Role,
    created_ms: i64,
}

/// Name of the token an agent job gets for itself (see `CoordMsg::StartJob`).
const JOB_TOKEN_PREFIX: &str = "job:";

fn job_token_name(job_id: &str) -> String {
    format!("{JOB_TOKEN_PREFIX}{job_id}")
}

/// What `GET /api/tokens` shows: never the secret.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TokenView {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub created_ms: i64,
}

/// Why `set_share` said no.
#[derive(Debug, PartialEq)]
pub enum ShareError {
    NoDevice,
    /// The device turned off changes from other devices.
    Refused,
    Offline,
    Invalid(String),
}

/// Owner id of the admin token (it is not in the token table).
const ADMIN_OWNER: &str = "admin";

fn cap_label(bytes: usize) -> String {
    if bytes >= 1 << 20 && bytes.is_multiple_of(1 << 20) { format!("{} MiB", bytes >> 20) } else { format!("{bytes} bytes") }
}

fn short_id(hash: &str) -> String {
    hash[..8].to_string()
}

pub struct Coordinator {
    inner: Mutex<Inner>,
    db: Mutex<Db>,
    events: broadcast::Sender<Event>,
    wake: Notify,
    next_conn: AtomicU64,
    /// Cleaning requests waiting for their device's answer.
    cleans: Mutex<HashMap<String, tokio::sync::oneshot::Sender<mito_proto::CleanResponse>>>,
    /// Serialises "is a continuation already in flight?" with submitting one.
    pub(crate) continuing: Mutex<()>,
    admin_token: String,
    pub schedules: crate::schedules::Schedules,
    pub workspaces: crate::workspaces::Workspaces,
    pub config: Config,
    /// Runs' heartbeats and the messages between their agents.
    mail: Mutex<runs::Mail>,
    mail_notify: Notify,
    /// The main machine took this standby's copy back.
    stepped_down: Notify,
}

/// Why a worker's handshake was refused.
#[derive(Debug)]
pub struct Refusal(pub String);

const PAIRING_TTL_MS: i64 = 10 * 60_000;

/// The one live pairing code.
struct Pairing {
    code: String,
    expires_ms: i64,
    role: Role,
    /// Also mint a worker token (the desktop app joins as both).
    with_worker: bool,
    /// Wrong guesses so far; the code dies at `MAX_PAIR_FAILURES`.
    failures: u32,
}

const MAX_PAIR_FAILURES: u32 = 5;

/// What a pairing code was traded for.
#[derive(Debug, Clone)]
pub struct Paired {
    pub token: String,
    pub role: Role,
    pub worker_token: Option<String>,
}

pub fn random_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Coordinator {
    pub fn new(config: Config) -> Result<Arc<Coordinator>> {
        let db = match &config.db_path {
            Some(p) => Db::open(p)?,
            None => Db::open_in_memory()?,
        };
        let admin_token = match (&config.admin_token, db.kv_get("admin_token")?) {
            // Stored too, so a standby's copy of this database accepts it.
            (Some(t), stored) => {
                if stored.as_deref() != Some(t.as_str()) {
                    db.kv_set("admin_token", t)?;
                }
                t.clone()
            }
            (None, Some(t)) => t,
            (None, None) => {
                let t = random_token();
                db.kv_set("admin_token", &t)?;
                t
            }
        };
        let tokens: HashMap<String, TokenRec> =
            db.tokens()?.into_iter().map(|(h, name, role, created_ms)| (h, TokenRec { name, role, created_ms })).collect();

        let now = now_ms();
        let mut devices = HashMap::new();
        for (info, last_seen_ms, draining, owner) in db.devices()? {
            devices.insert(
                info.device_id.clone(),
                DeviceEntry {
                    info,
                    resources: Resources::default(),
                    draining,
                    owner,
                    last_seen_ms,
                    connected_ms: None,
                    conn: None,
                },
            );
        }
        let mut jobs = HashMap::new();
        for mut job in db.jobs()? {
            let mut entry_orphaned = None;
            if job.state.is_active() {
                // We restarted while it ran: give its worker time to come back.
                job.state = JobState::Orphaned;
                job.mem_now_mb = None;
                entry_orphaned = Some(now);
                db.save_job(&job)?;
            }
            let next_seq = db.last_log_seq(&job.id)?.map(|s| s + 1).unwrap_or(0);
            let mut e = JobEntry::new(job);
            e.orphaned_ms = entry_orphaned;
            e.next_seq = next_seq;
            (e.log_bytes, e.log_truncated) = db.log_usage(&e.job.id)?;
            jobs.insert(e.job.id.clone(), e);
        }

        let mail = runs::Mail::load(&db)?;
        let (events, _) = broadcast::channel(4096);
        Ok(Arc::new(Coordinator {
            inner: Mutex::new(Inner { devices, jobs, tokens, pairing: None, last_pair_failure_ms: 0 }),
            db: Mutex::new(db),
            events,
            wake: Notify::new(),
            next_conn: AtomicU64::new(1),
            cleans: Mutex::new(HashMap::new()),
            continuing: Mutex::new(()),
            admin_token,
            schedules: crate::schedules::Schedules::open(config.db_path.as_deref())?,
            workspaces: crate::workspaces::Workspaces::open(config.db_path.as_deref()),
            config,
            mail: Mutex::new(mail),
            stepped_down: Notify::new(),
            mail_notify: Notify::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, ev: Event) {
        let _ = self.events.send(ev);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Ask the scheduler to run soon.
    pub fn kick(&self) {
        self.wake.notify_one();
    }

    // ----- auth ---------------------------------------------------------

    pub fn admin_token(&self) -> &str {
        &self.admin_token
    }

    /// Who a token is and what it may do: an owner id (the token's hash, or
    /// `admin`) and a role. `None` if it is not a valid token.
    fn authenticate(&self, token: &str) -> Option<(String, Role)> {
        if ct_eq(token, &self.admin_token) {
            return Some((ADMIN_OWNER.to_string(), Role::Admin));
        }
        let hash = hash_token(token);
        let role = self.lock().tokens.get(&hash).map(|t| t.role)?;
        Some((hash, role))
    }

    /// A client token for one job, stored so it survives a restart, and
    /// removed by `tick` once the job has ended.
    fn mint_job_token(&self, tokens: &mut HashMap<String, TokenRec>, job_id: &str) -> Option<String> {
        let token = random_token();
        let hash = hash_token(&token);
        let name = job_token_name(job_id);
        let created_ms = now_ms();
        if let Err(e) = self.db().add_token(&hash, &name, Role::Client, created_ms) {
            warn!(job = %job_id, error = %e, "could not store the job's token; it runs without mito access");
            return None;
        }
        tokens.insert(hash, TokenRec { name, role: Role::Client, created_ms });
        Some(token)
    }

    /// The job a token was minted for, if it is a job's own token.
    pub fn token_job(&self, token: &str) -> Option<JobId> {
        let hash = hash_token(token);
        self.lock().tokens.get(&hash)?.name.strip_prefix(JOB_TOKEN_PREFIX).map(str::to_string)
    }

    /// The role a token grants, or `None` if it is not a valid token.
    pub fn token_role(&self, token: &str) -> Option<Role> {
        self.authenticate(token).map(|(_, role)| role)
    }

    /// Issued tokens, oldest first. The admin token is not listed.
    pub fn list_tokens(&self) -> Vec<TokenView> {
        let mut v: Vec<TokenView> = self
            .lock()
            .tokens
            .iter()
            .filter(|(_, t)| !t.name.starts_with(JOB_TOKEN_PREFIX) && !t.name.starts_with(standby::TOKEN_PREFIX))
            .map(|(h, t)| TokenView { id: short_id(h), name: t.name.clone(), role: t.role, created_ms: t.created_ms })
            .collect();
        v.sort_by(|a, b| a.created_ms.cmp(&b.created_ms).then(a.id.cmp(&b.id)));
        v
    }

    /// Delete a token and cut off any worker connected with it.
    pub fn revoke_token(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        let hash = inner.tokens.keys().find(|h| short_id(h) == id).cloned().ok_or_else(|| anyhow!("no such token"))?;
        self.db().delete_token(&hash)?;
        inner.tokens.remove(&hash);
        for d in inner.devices.values() {
            if let Some(conn) = d.conn.as_ref().filter(|c| c.owner == hash) {
                let _ = conn.tx.send(CoordMsg::Refused { reason: "this token was revoked".into() });
            }
        }
        info!(token = id, "token revoked");
        Ok(())
    }

    /// A fresh 6-digit pairing code, valid for ten minutes. The token it
    /// yields has the given role.
    pub fn new_pairing_code(&self, role: Role) -> (String, i64) {
        self.new_pairing_code_with(role, false)
    }

    /// Like `new_pairing_code`; with `with_worker` the code also yields a
    /// worker token, for the desktop app.
    pub fn new_pairing_code_with(&self, role: Role, with_worker: bool) -> (String, i64) {
        let n = uuid::Uuid::new_v4().as_u128() % 1_000_000;
        let code = format!("{n:06}");
        let expires_ms = now_ms() + PAIRING_TTL_MS;
        self.lock().pairing = Some(Pairing { code: code.clone(), expires_ms, role, with_worker, failures: 0 });
        (code, expires_ms)
    }

    /// Trade a pairing code for a long-lived token. Codes are single-use, and
    /// die after `MAX_PAIR_FAILURES` wrong guesses so the 6 digits cannot be
    /// brute-forced from the LAN.
    pub fn pair(&self, code: &str, name: &str) -> Result<Paired> {
        let now = now_ms();
        let mut inner = self.lock();
        if now - inner.last_pair_failure_ms < self.config.pair_throttle_ms {
            bail!("too many attempts, wait a moment");
        }
        let hit = match inner.pairing.as_mut() {
            Some(p) if p.expires_ms > now => {
                if ct_eq(&p.code, code.trim()) {
                    Some((p.role, p.with_worker))
                } else {
                    p.failures += 1;
                    if p.failures >= MAX_PAIR_FAILURES {
                        warn!("pairing code invalidated after {MAX_PAIR_FAILURES} wrong attempts");
                        inner.pairing = None;
                    }
                    None
                }
            }
            _ => None,
        };
        let Some((role, with_worker)) = hit else {
            inner.last_pair_failure_ms = now;
            bail!("invalid or expired pairing code");
        };
        inner.pairing = None;
        let mut mint = |role: Role| -> Result<String> {
            let (token, hash) = loop {
                let token = random_token();
                let hash = hash_token(&token);
                // Short ids must be unique so revoking by id is unambiguous.
                if !inner.tokens.keys().any(|h| short_id(h) == short_id(&hash)) {
                    break (token, hash);
                }
            };
            let created_ms = now_ms();
            self.db().add_token(&hash, name, role, created_ms)?;
            inner.tokens.insert(hash, TokenRec { name: name.to_string(), role, created_ms });
            Ok(token)
        };
        let token = mint(role)?;
        let worker_token = if with_worker && role != Role::Worker { Some(mint(Role::Worker)?) } else { None };
        info!(client = name, role = role.as_str(), with_worker, "paired a new client");
        Ok(Paired { token, role, worker_token })
    }

    // ----- jobs -----------------------------------------------------------

    pub fn submit(&self, spec: JobSpec) -> Result<Job> {
        validate(&spec)?;
        if let Some(name) = spec.workspace.name()
            && !self.workspaces.exists(name)
        {
            bail!("there is no workspace called {name}; make one with `mito workspace init` in its folder");
        }
        let job = Job {
            id: new_id(),
            spec,
            state: JobState::Queued,
            device_id: None,
            attempt: 1,
            created_ms: now_ms(),
            started_ms: None,
            finished_ms: None,
            exit_code: None,
            error: None,
            peak_mem_mb: None,
            pending_reason: Some("waiting for the scheduler".into()),
            changes: None,
            activity: None,
            agent_session: None,
            summary: None,
            restarts: 0,
            mem_now_mb: None,
        };
        self.db().save_job(&job)?;
        self.lock().jobs.insert(job.id.clone(), JobEntry::new(job.clone()));
        info!(job = %job.id, what = %job.spec.kind.summary(), "job submitted");
        self.emit(Event::Job { job: Box::new(job.clone()) });
        self.kick();
        Ok(job)
    }

    /// What finished jobs changed in the workspace `name`, newest first.
    pub fn workspace_changes(&self, name: &str) -> Vec<mito_proto::WorkspaceChange> {
        let applied = self.workspaces.applied(name);
        let notes = self.workspaces.notes(name);
        let inner = self.lock();
        let mut v: Vec<_> = inner
            .jobs
            .values()
            .map(|e| &e.job)
            .filter(|j| j.state.is_terminal() && j.spec.workspace.name() == Some(name))
            .filter_map(|j| {
                let changes = j.changes.clone().filter(|c| !c.is_empty())?;
                Some(mito_proto::WorkspaceChange {
                    job_id: j.id.clone(),
                    title: j.spec.name.clone().unwrap_or_else(|| j.spec.kind.summary()),
                    device: j.device_id.as_ref().map(|d| inner.devices.get(d).map_or_else(|| d.clone(), |e| e.info.name.clone())),
                    finished_ms: j.finished_ms,
                    changes,
                    applied_ms: applied.get(&j.id).copied(),
                    note: notes.get(&j.id).map(|n| n.text.clone()),
                    closed: notes.get(&j.id).is_some_and(|n| n.closed),
                })
            })
            .collect();
        v.sort_by_key(|c| std::cmp::Reverse(c.finished_ms));
        v
    }

    pub fn job(&self, id: &str) -> Option<Job> {
        self.lock().jobs.get(id).map(|e| e.job.clone())
    }

    /// Newest first.
    pub fn jobs(&self, state: Option<JobState>, limit: usize) -> Vec<Job> {
        let inner = self.lock();
        let mut v: Vec<Job> =
            inner.jobs.values().filter(|e| state.is_none_or(|s| e.job.state == s)).map(|e| e.job.clone()).collect();
        v.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then(b.id.cmp(&a.id)));
        v.truncate(limit);
        v
    }

    /// What a job changed in its git workspace, if it reported any.
    pub fn changes(&self, id: &str) -> Result<Option<mito_proto::JobChanges>> {
        self.db().changes(id)
    }

    pub fn logs(&self, id: &str, after_seq: Option<u64>, limit: usize) -> Result<Vec<LogChunk>> {
        {
            let inner = self.lock();
            if let Some(e) = inner.jobs.get(id)
                && e.job.spec.private
            {
                // Held in memory while it runs; nothing once it has ended.
                if e.job.state.is_terminal() {
                    return Ok(Vec::new());
                }
                return Ok(e.private_log.iter().filter(|c| after_seq.is_none_or(|a| c.seq > a)).take(limit).cloned().collect());
            }
        }
        self.db().logs(id, after_seq, limit)
    }

    pub fn cancel(&self, id: &str) -> Result<Job> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let e = inner.jobs.get_mut(id).ok_or_else(|| anyhow!("no such job"))?;
        if e.job.state.is_terminal() {
            return Ok(e.job.clone());
        }
        e.cancel_requested = true;
        let conn = e.job.device_id.as_ref().and_then(|d| inner.devices.get(d)).and_then(|d| d.conn.as_ref());
        match (e.job.state, conn) {
            (JobState::Assigned | JobState::Running | JobState::Paused, Some(conn)) => {
                let _ = conn.tx.send(CoordMsg::CancelJob { job_id: id.to_string() });
                Ok(e.job.clone())
            }
            _ => {
                // Queued, or its device is gone: nothing to stop remotely.
                e.job.state = JobState::Cancelled;
                e.job.finished_ms = Some(now_ms());
                e.job.pending_reason = None;
                let job = e.job.clone();
                self.persist_job(&job);
                Ok(job)
            }
        }
    }

    /// Freeze (`paused`) or resume a running job on its device. The state
    /// changes when the worker confirms.
    pub fn set_paused(&self, id: &str, paused: bool) -> Result<Job> {
        let inner = self.lock();
        let e = inner.jobs.get(id).ok_or_else(|| anyhow!("no such job"))?;
        let want = if paused { JobState::Running } else { JobState::Paused };
        if e.job.state == if paused { JobState::Paused } else { JobState::Running } {
            return Ok(e.job.clone());
        }
        if e.job.state != want {
            bail!("only a {} job can be {}", want.as_str(), if paused { "paused" } else { "resumed" });
        }
        let conn = e
            .job
            .device_id
            .as_ref()
            .and_then(|d| inner.devices.get(d))
            .and_then(|d| d.conn.as_ref())
            .ok_or_else(|| anyhow!("its device is offline"))?;
        let job_id = id.to_string();
        let _ = conn.tx.send(if paused { CoordMsg::PauseJob { job_id } } else { CoordMsg::ResumeJob { job_id } });
        Ok(e.job.clone())
    }

    /// Send keystrokes to a running job that has a terminal.
    pub fn job_input(&self, id: &str, data: String) -> Result<()> {
        self.to_pty_job(id, |job_id| CoordMsg::JobInput { job_id, data })
    }

    /// Tell a running job's terminal its window changed size.
    pub fn job_resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
            bail!("cols and rows must be between 1 and 1000");
        }
        self.to_pty_job(id, |job_id| CoordMsg::JobResize { job_id, cols, rows })
    }

    fn to_pty_job(&self, id: &str, msg: impl FnOnce(String) -> CoordMsg) -> Result<()> {
        let inner = self.lock();
        let e = inner.jobs.get(id).ok_or_else(|| anyhow!("no such job"))?;
        if e.job.spec.pty.is_none() {
            bail!("this job has no terminal");
        }
        if e.job.state != JobState::Running {
            bail!("the job is not running");
        }
        let conn = e
            .job
            .device_id
            .as_ref()
            .and_then(|d| inner.devices.get(d))
            .and_then(|d| d.conn.as_ref())
            .ok_or_else(|| anyhow!("its device is offline"))?;
        let _ = conn.tx.send(msg(id.to_string()));
        Ok(())
    }

    fn persist_job(&self, job: &Job) {
        if let Err(err) = self.db().save_job(job) {
            warn!(%err, "saving job failed");
        }
        self.emit(Event::Job { job: Box::new(job.clone()) });
    }

    // ----- devices --------------------------------------------------------

    pub fn devices(&self) -> Vec<DeviceView> {
        let inner = self.lock();
        let mut v: Vec<DeviceView> = inner.devices.values().map(|d| view(&inner, d)).collect();
        v.sort_by(|a, b| b.online.cmp(&a.online).then(a.info.name.cmp(&b.info.name)));
        v
    }

    pub fn device(&self, id_or_name: &str) -> Option<DeviceView> {
        let inner = self.lock();
        find_device(&inner, id_or_name).map(|d| view(&inner, d))
    }

    pub fn set_draining(&self, id_or_name: &str, draining: bool) -> Result<DeviceView> {
        let mut inner = self.lock();
        let id = find_device(&inner, id_or_name).map(|d| d.info.device_id.clone()).ok_or_else(|| anyhow!("no such device"))?;
        let d = inner.devices.get_mut(&id).unwrap();
        d.draining = draining;
        self.db().save_device(&d.info, d.last_seen_ms, draining, d.owner.as_deref())?;
        let v = view(&inner, inner.devices.get(&id).unwrap());
        self.emit(Event::Device { device: Box::new(v.clone()) });
        drop(inner);
        self.kick();
        Ok(v)
    }

    /// Ask a device to measure or clear its caches and wait for the answer.
    /// `Ok(None)` means it didn't answer in time (or is an older worker).
    pub async fn clean_device(
        &self,
        id_or_name: &str,
        req: mito_proto::CleanRequest,
        wait: std::time::Duration,
    ) -> Result<Option<mito_proto::CleanResponse>> {
        let request_id = new_id();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let inner = self.lock();
            let d = find_device(&inner, id_or_name).ok_or_else(|| anyhow!("no such device"))?;
            let conn = d.conn.as_ref().ok_or_else(|| anyhow!("that device is offline"))?;
            self.cleans.lock().unwrap_or_else(|e| e.into_inner()).insert(request_id.clone(), tx);
            let kinds = if req.kinds.is_empty() { mito_proto::CleanKind::ALL.to_vec() } else { req.kinds };
            let _ = conn.tx.send(CoordMsg::Clean { request_id: request_id.clone(), kinds, dry_run: req.dry_run });
        }
        let got = tokio::time::timeout(wait, rx).await;
        self.cleans.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
        Ok(got.ok().and_then(|r| r.ok()))
    }

    /// Pass new sharing limits on to a device's worker.
    pub fn set_share(&self, id_or_name: &str, share: Share) -> std::result::Result<DeviceView, ShareError> {
        let inner = self.lock();
        let d = find_device(&inner, id_or_name).ok_or(ShareError::NoDevice)?;
        if !d.info.remote_share {
            return Err(ShareError::Refused);
        }
        let Some(conn) = &d.conn else { return Err(ShareError::Offline) };
        if let Some(m) = share.mem_mb {
            let total = d.resources.mem_total_mb;
            if m < 256 || m > total {
                return Err(ShareError::Invalid(format!("memory must be between 256 MB and {total} MB")));
            }
        }
        if share.cpus.is_some_and(|c| c.is_nan() || c < 0.1) {
            return Err(ShareError::Invalid("cpus must be at least 0.1".into()));
        }
        if share.disk_mb == Some(0) {
            return Err(ShareError::Invalid("disk must be more than 0".into()));
        }
        let _ = conn.tx.send(CoordMsg::SetShare { share });
        Ok(view(&inner, d))
    }

    pub fn forget_device(&self, id_or_name: &str) -> Result<()> {
        let mut inner = self.lock();
        let d = find_device(&inner, id_or_name).ok_or_else(|| anyhow!("no such device"))?;
        if d.conn.is_some() {
            bail!("device is online; stop its worker first");
        }
        let id = d.info.device_id.clone();
        inner.devices.remove(&id);
        self.db().forget_device(&id)?;
        Ok(())
    }

    pub fn summary(&self) -> ClusterSummary {
        let inner = self.lock();
        let (standby, _) = self.standby_setting();
        let mut s = ClusterSummary {
            coordinator_version: env!("CARGO_PKG_VERSION").into(),
            fallbacks: self.fallbacks(),
            standby,
            serving_as_standby: self.config.serving_as_standby,
            ..Default::default()
        };
        for d in inner.devices.values() {
            s.devices_total += 1;
            if d.conn.is_some() {
                s.devices_online += 1;
                s.cpu_cores = s.cpu_cores.saturating_add(d.resources.cpu_cores);
                s.mem_total_mb = s.mem_total_mb.saturating_add(d.resources.mem_total_mb);
                s.mem_available_mb = s.mem_available_mb.saturating_add(d.resources.mem_available_mb);
            }
        }
        for e in inner.jobs.values() {
            match e.job.state {
                JobState::Queued => s.jobs_queued += 1,
                st if st.is_active() => {
                    s.jobs_running += 1;
                    s.mem_reserved_mb = s.mem_reserved_mb.saturating_add(e.job.spec.resources.mem_mb);
                }
                _ => s.jobs_finished += 1,
            }
        }
        s
    }

    // ----- worker connections ----------------------------------------------

    /// Handle a worker's `Hello`. On success returns the connection id that
    /// must accompany its later messages.
    pub fn worker_connected(
        &self,
        hello: WorkerMsg,
        tx: mpsc::UnboundedSender<CoordMsg>,
    ) -> std::result::Result<(DeviceId, u64), Refusal> {
        let WorkerMsg::Hello { protocol, token, device, resources, running_jobs, paused_jobs } = hello else {
            return Err(Refusal("expected hello".into()));
        };
        if protocol != PROTOCOL_VERSION {
            return Err(Refusal(format!("protocol {protocol} unsupported (coordinator speaks {PROTOCOL_VERSION})")));
        }
        let owner = match self.authenticate(&token) {
            None => return Err(Refusal("invalid token".into())),
            Some((_, role)) if !role.can_work() => {
                return Err(Refusal(format!("a {} token cannot join as a worker", role.as_str())));
            }
            Some((owner, _)) => owner,
        };
        if device.device_id.is_empty() {
            return Err(Refusal("empty device id".into()));
        }
        let now = now_ms();
        let conn_id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let id = device.device_id.clone();
        let mut inner = self.lock();

        // A device belongs to the token that first registered it; nobody
        // else may connect as it (that would hijack its jobs). Devices from
        // before owners were recorded are claimed by whoever connects first.
        let existing_owner = inner.devices.get(&id).and_then(|d| d.owner.clone());
        if existing_owner.as_ref().is_some_and(|o| *o != owner) {
            warn!(device = %id, "refused a connection from a token that does not own the device");
            return Err(Refusal("this device id belongs to another token".into()));
        }
        let draining = inner.devices.get(&id).map(|d| d.draining).unwrap_or(false);
        if let Some(old) = inner.devices.get(&id).and_then(|d| d.conn.as_ref()) {
            info!(device = %id, "replacing an older connection from the same device");
            let _ = old.tx.send(CoordMsg::Refused { reason: "superseded by a newer connection".into() });
        }
        let _ = self.db().save_device(&device, now, draining, Some(&owner));
        let _ = tx.send(CoordMsg::Welcome {
            heartbeat_ms: self.config.heartbeat_ms,
            coordinator_version: env!("CARGO_PKG_VERSION").into(),
        });
        self.greet_standby(&mut inner, &id, &device, &tx);
        inner.devices.insert(
            id.clone(),
            DeviceEntry {
                info: device,
                resources,
                draining,
                owner: Some(owner.clone()),
                last_seen_ms: now,
                connected_ms: Some(now),
                conn: Some(Conn { id: conn_id, owner, tx: tx.clone() }),
            },
        );

        // Reconcile what the worker still runs with what we think it runs.
        let mut changed = Vec::new();
        for job_id in &running_jobs {
            match inner.jobs.get_mut(job_id) {
                Some(e) if e.job.state.is_active() && e.job.device_id.as_deref() == Some(id.as_str()) => {
                    let state = if paused_jobs.contains(job_id) { JobState::Paused } else { JobState::Running };
                    if e.job.state != state {
                        e.job.state = state;
                        e.job.started_ms.get_or_insert(now);
                        changed.push(e.job.clone());
                    }
                    e.orphaned_ms = None;
                    if e.cancel_requested {
                        let _ = tx.send(CoordMsg::CancelJob { job_id: job_id.clone() });
                    }
                }
                _ => {
                    let _ = tx.send(CoordMsg::DropJob { job_id: job_id.clone() });
                }
            }
        }
        for e in inner.jobs.values_mut() {
            if e.job.state.is_active()
                && e.job.device_id.as_deref() == Some(id.as_str())
                && !running_jobs.contains(&e.job.id)
            {
                // The worker restarted and lost it.
                lost(e, now, "its worker restarted");
                changed.push(e.job.clone());
            }
        }
        let v = view(&inner, inner.devices.get(&id).unwrap());
        drop(inner);
        info!(device = %id, name = %v.info.name, platform = v.info.platform.as_str(), mem_mb = v.resources.mem_total_mb, "worker connected");
        for job in changed {
            self.persist_job(&job);
        }
        self.emit(Event::Device { device: Box::new(v) });
        self.kick();
        Ok((id, conn_id))
    }

    pub fn worker_message(&self, device_id: &str, conn_id: u64, msg: WorkerMsg) {
        let now = now_ms();
        let mut inner = self.lock();
        let inner = &mut *inner;
        let Some(dev) = inner.devices.get_mut(device_id) else { return };
        if dev.conn.as_ref().map(|c| c.id) != Some(conn_id) {
            return; // a superseded connection
        }
        dev.last_seen_ms = now;

        match msg {
            WorkerMsg::Hello { .. } => {}
            WorkerMsg::Telemetry { resources, jobs_mem, .. } => {
                dev.resources = resources;
                // Each running job's memory now; jobs the worker no longer lists have none.
                let mut changed = Vec::new();
                for e in inner.jobs.values_mut().filter(|e| e.job.device_id.as_deref() == Some(device_id)) {
                    let now_mb = if e.job.state.is_active() {
                        jobs_mem.iter().find(|m| m.job_id == e.job.id).map(|m| m.mem_mb)
                    } else {
                        None
                    };
                    if e.job.mem_now_mb != now_mb {
                        let notable = match (e.job.mem_now_mb, now_mb) {
                            (Some(a), Some(b)) => a.abs_diff(b) >= 8,
                            _ => true,
                        };
                        e.job.mem_now_mb = now_mb;
                        if notable {
                            changed.push(e.job.clone());
                        }
                    }
                }
                for job in changed {
                    self.emit(Event::Job { job: Box::new(job) });
                }
                let v = view(inner, inner.devices.get(device_id).unwrap());
                let _ = self.db().touch_device(device_id, now);
                self.emit(Event::Device { device: Box::new(v) });
                self.kick();
            }
            WorkerMsg::JobStarted { job_id, .. } => {
                if let Some(e) = owned(&mut inner.jobs, &job_id, device_id)
                    && e.job.state == JobState::Assigned {
                        e.job.state = JobState::Running;
                        e.job.started_ms = Some(now);
                        let job = e.job.clone();
                        self.persist_job(&job);
                    }
            }
            WorkerMsg::JobPaused { job_id, paused } => {
                if let Some(e) = owned(&mut inner.jobs, &job_id, device_id) {
                    let state = if paused { JobState::Paused } else { JobState::Running };
                    if e.job.state != state && matches!(e.job.state, JobState::Running | JobState::Paused) {
                        e.job.state = state;
                        let job = e.job.clone();
                        info!(job = %job_id, state = job.state.as_str(), "job paused or resumed");
                        self.persist_job(&job);
                        self.kick();
                    }
                }
            }
            WorkerMsg::JobOutput { job_id, mut chunk } => {
                let Some(e) = owned(&mut inner.jobs, &job_id, device_id) else { return };
                let private = e.job.spec.private;
                if !private && chunk.stream == Stream::Stdout && e.track_activity(&chunk.data, now) {
                    let job = e.job.clone();
                    self.persist_job(&job);
                }
                if e.log_bytes >= self.config.log_cap_bytes {
                    if !e.log_truncated {
                        e.log_truncated = true;
                        warn!(job = %job_id, "log cap reached; dropping further output");
                        let marker = LogChunk {
                            seq: e.next_seq,
                            stream: Stream::System,
                            data: format!("[output truncated: over {}]", cap_label(self.config.log_cap_bytes)),
                            ts_ms: now,
                        };
                        e.next_seq += 1;
                        e.log_bytes += marker.data.len();
                        if private {
                            e.private_log.push(marker.clone());
                        } else if let Err(err) = self.db().append_log(&job_id, &marker) {
                            warn!(%err, "storing log failed");
                        }
                        self.emit(Event::Log { job_id, chunk: marker, private });
                    }
                    return;
                }
                e.log_bytes += chunk.data.len();
                chunk.seq = e.next_seq;
                e.next_seq += 1;
                if private {
                    e.private_log.push(chunk.clone());
                } else if let Err(err) = self.db().append_log(&job_id, &chunk) {
                    warn!(%err, "storing log failed");
                }
                self.emit(Event::Log { job_id, chunk, private });
            }
            WorkerMsg::CleanReport { request_id, items, report } => {
                let tx = self.cleans.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
                if let Some(tx) = tx {
                    let _ = tx.send(mito_proto::CleanResponse { items, report });
                }
            }
            WorkerMsg::JobChanges { job_id, changes } => {
                let Some(e) = owned(&mut inner.jobs, &job_id, device_id) else { return };
                if let Err(err) = self.db().save_changes(&job_id, &changes) {
                    warn!(%err, "storing job changes failed");
                    return;
                }
                info!(job = %job_id, changes = %changes.summary, "job changes stored");
                e.job.changes = Some(changes.summary.clone());
                crate::activity::fill_diff(&mut e.job);
                let job = e.job.clone();
                self.persist_job(&job);
            }
            WorkerMsg::JobExited { job_id, outcome } => {
                let Some(e) = owned(&mut inner.jobs, &job_id, device_id) else { return };
                let mut state = outcome.final_state();
                // A private job's output goes when it does.
                e.private_log = Vec::new();
                if e.cancel_requested && !matches!(state, JobState::Succeeded) {
                    state = JobState::Cancelled;
                }
                e.job.state = state;
                e.line_buf = String::new();
                e.job.finished_ms = Some(now);
                e.job.exit_code = outcome.exit_code;
                e.job.peak_mem_mb = outcome.peak_mem_mb;
                e.job.mem_now_mb = None;
                e.job.pending_reason = None;
                crate::activity::fill_diff(&mut e.job);
                e.job.error = match &outcome.reason {
                    ExitReason::SpawnFailed { message } => Some(message.clone()),
                    ExitReason::TimedOut => Some("timed out".into()),
                    ExitReason::MemoryExceeded => Some(match e.job.spec.limits.max_mem_mb {
                        Some(max) => format!("exceeded its memory limit of {max} MB"),
                        None => "stopped: its device ran short of memory".into(),
                    }),
                    ExitReason::Exited if outcome.exit_code != Some(0) => {
                        Some(format!("exited with code {}", outcome.exit_code.map_or("?".into(), |c| c.to_string())))
                    }
                    _ => None,
                };
                // Run it again if it may be restarted after failing, preferring another device.
                if matches!(e.job.state, JobState::Failed | JobState::TimedOut | JobState::MemoryExceeded)
                    && !e.cancel_requested
                    && e.job.restarts < e.job.spec.restart_on_fail
                {
                    e.job.restarts += 1;
                    let why = e.job.error.take().unwrap_or_else(|| "it failed".into());
                    e.job.state = JobState::Queued;
                    e.job.device_id = None;
                    e.job.started_ms = None;
                    e.job.finished_ms = None;
                    e.job.exit_code = None;
                    e.job.changes = None;
                    e.job.agent_session = None;
                    e.job.summary = None;
                    e.job.activity = None;
                    e.job.pending_reason =
                        Some(format!("restarted ({} of {}) because {why}", e.job.restarts, e.job.spec.restart_on_fail));
                    e.avoid = Some((device_id.to_string(), now));
                    let job = e.job.clone();
                    info!(job = %job_id, restarts = job.restarts, "job failed; restarting it");
                    self.persist_job(&job);
                    self.kick();
                    return;
                }
                let job = e.job.clone();
                info!(job = %job_id, state = job.state.as_str(), "job finished");
                self.persist_job(&job);
                self.kick();
            }
            WorkerMsg::JobRejected { job_id, reason } => {
                let Some(e) = owned(&mut inner.jobs, &job_id, device_id) else { return };
                warn!(job = %job_id, device = device_id, %reason, "worker rejected job");
                if e.cancel_requested {
                    // Cancelled while it was on its way: finish it, don't re-queue it.
                    e.job.state = JobState::Cancelled;
                    e.job.device_id = None;
                    e.job.finished_ms = Some(now);
                    e.job.pending_reason = None;
                    let job = e.job.clone();
                    self.persist_job(&job);
                    return;
                }
                e.job.state = JobState::Queued;
                e.job.device_id = None;
                e.job.pending_reason = Some(format!("rejected by a device: {reason}"));
                e.avoid = Some((device_id.to_string(), now));
                let job = e.job.clone();
                self.persist_job(&job);
                self.kick();
            }
        }
    }

    pub fn worker_disconnected(&self, device_id: &str, conn_id: u64) {
        let now = now_ms();
        let mut inner = self.lock();
        let Some(dev) = inner.devices.get_mut(device_id) else { return };
        if dev.conn.as_ref().map(|c| c.id) != Some(conn_id) {
            return;
        }
        dev.conn = None;
        dev.connected_ms = None;
        let mut changed = Vec::new();
        for e in inner.jobs.values_mut() {
            if e.job.state.is_active() && e.job.device_id.as_deref() == Some(device_id) && e.orphaned_ms.is_none() {
                e.job.state = JobState::Orphaned;
                e.job.mem_now_mb = None;
                e.orphaned_ms = Some(now);
                e.job.pending_reason = Some("device disconnected; waiting for it to return".into());
                changed.push(e.job.clone());
            }
        }
        let v = view(&inner, inner.devices.get(device_id).unwrap());
        drop(inner);
        info!(device = device_id, orphaned = changed.len(), "worker disconnected");
        for job in changed {
            self.persist_job(&job);
        }
        self.emit(Event::Device { device: Box::new(v) });
        self.kick();
    }

    // ----- scheduling -------------------------------------------------------

    /// Run forever: place queued jobs, expire orphans, notice silent workers.
    pub async fn run(self: Arc<Self>) {
        // On its own: git may take a while, and jobs must not wait for it.
        let landing = async {
            loop {
                let c = self.clone();
                let _ = tokio::task::spawn_blocking(move || c.land_changes()).await;
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
            }
        };
        tokio::join!(landing, self.clone().place_jobs());
    }

    async fn place_jobs(self: Arc<Self>) {
        loop {
            self.tick(now_ms());
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(1000)) => {}
            }
        }
    }

    pub fn tick(&self, now: i64) {
        let silent: Vec<(DeviceId, u64)> = {
            let inner = self.lock();
            inner
                .devices
                .values()
                .filter_map(|d| d.conn.as_ref().map(|c| (d, c.id)))
                .filter(|(d, _)| now - d.last_seen_ms > self.config.offline_after_ms)
                .map(|(d, c)| (d.info.device_id.clone(), c))
                .collect()
        };
        for (id, conn) in silent {
            warn!(device = %id, "no heartbeat; treating as disconnected");
            self.worker_disconnected(&id, conn);
        }

        let mut changed = Vec::new();
        {
            let mut inner = self.lock();
            let inner = &mut *inner;

            for e in inner.jobs.values_mut() {
                if e.job.state == JobState::Orphaned
                    && e.orphaned_ms.is_some_and(|t| now - t >= self.config.orphan_grace_ms)
                {
                    lost(e, now, "its device did not come back");
                    changed.push(e.job.clone());
                }
            }

            // A job's own token goes when the job ends.
            let spent: Vec<String> = inner
                .tokens
                .iter()
                .filter_map(|(h, t)| {
                    let id = t.name.strip_prefix(JOB_TOKEN_PREFIX)?;
                    inner.jobs.get(id).is_none_or(|e| e.job.state.is_terminal()).then(|| h.clone())
                })
                .collect();
            for h in spent {
                inner.tokens.remove(&h);
                let _ = self.db().delete_token(&h);
            }

            let mut queued: Vec<JobId> =
                inner.jobs.values().filter(|e| e.job.state == JobState::Queued).map(|e| e.job.id.clone()).collect();
            queued.sort_by_key(|id| inner.jobs[id].job.created_ms);

            for job_id in queued {
                let placement = {
                    let e = &inner.jobs[&job_id];
                    let avoid = e.avoid.as_ref().filter(|(_, t)| now - t < 10_000).map(|(d, _)| d.as_str());
                    let cands = candidates(inner);
                    scheduler::place(&e.job.spec, &cands, now, avoid)
                };
                let e = inner.jobs.get_mut(&job_id).unwrap();
                match placement {
                    Ok(dev_id) => {
                        let conn = inner.devices.get(&dev_id).and_then(|d| d.conn.as_ref()).unwrap();
                        e.job.state = JobState::Assigned;
                        e.job.device_id = Some(dev_id.clone());
                        e.job.pending_reason = None;
                        e.placed_ms = now;
                        // An agent job gets a token of its own, so it can use mito too.
                        let access = matches!(e.job.spec.kind, JobKind::Agent { .. }).then(|| self.mint_job_token(&mut inner.tokens, &job_id)).flatten();
                        let _ = conn.tx.send(CoordMsg::StartJob {
                            job_id: job_id.clone(),
                            attempt: e.job.attempt,
                            spec: e.job.spec.clone(),
                            access,
                        });
                        info!(job = %job_id, device = %dev_id, mem_mb = e.job.spec.resources.mem_mb, "job placed");
                        changed.push(e.job.clone());
                    }
                    Err(reason) => {
                        if e.job.pending_reason.as_deref() != Some(reason.as_str()) {
                            e.job.pending_reason = Some(reason);
                            changed.push(e.job.clone());
                        }
                    }
                }
            }
        }
        for job in changed {
            self.persist_job(&job);
        }
    }
}

const MAX_CPU: f32 = 1024.0;
const MAX_MEM_MB: u64 = 16 * 1024 * 1024; // 16 TiB
const MAX_DISK_MB: u64 = 1024 * 1024 * 1024; // 1 PiB
const MAX_RETRIES: u32 = 10;

fn validate(spec: &JobSpec) -> Result<()> {
    match &spec.kind {
        JobKind::Command { program, .. } if program.trim().is_empty() => bail!("command program is empty"),
        JobKind::Shell { script } if script.trim().is_empty() => bail!("shell script is empty"),
        JobKind::Agent { agent, prompt, .. } if agent.trim().is_empty() || prompt.trim().is_empty() => {
            bail!("agent jobs need an agent and a prompt")
        }
        _ => {}
    }
    if spec.backend == BackendKind::Docker && spec.image.as_deref().is_none_or(|i| i.trim().is_empty()) {
        bail!("docker jobs need an image");
    }
    let r = &spec.resources;
    if r.mem_mb == 0 {
        bail!("resources.mem_mb must be at least 1");
    }
    // Bounds keep the scheduler's sums far from overflow and its comparisons
    // meaningful: a negative or NaN cpu would otherwise always "fit" and lower
    // the device's committed CPU for every job after it.
    if !(r.cpu.is_finite() && r.cpu > 0.0 && r.cpu <= MAX_CPU) {
        bail!("resources.cpu must be a number above 0 and at most {MAX_CPU}");
    }
    if r.mem_mb > MAX_MEM_MB {
        bail!("resources.mem_mb is larger than any device ({MAX_MEM_MB} MB at most)");
    }
    if r.disk_mb > MAX_DISK_MB {
        bail!("resources.disk_mb is larger than any device ({MAX_DISK_MB} MB at most)");
    }
    if spec.limits.max_mem_mb.is_some_and(|m| m == 0 || m > MAX_MEM_MB) {
        bail!("limits.max_mem_mb must be between 1 and {MAX_MEM_MB}");
    }
    if spec.max_retries > MAX_RETRIES {
        bail!("max_retries is at most {MAX_RETRIES}");
    }
    if spec.restart_on_fail > mito_proto::MAX_RESTART_ON_FAIL {
        bail!("restart_on_fail is at most {}", mito_proto::MAX_RESTART_ON_FAIL);
    }
    if let Some(n) = spec.placement.needs.iter().find(|n| !mito_proto::TOOLCHAINS.iter().any(|t| t.eq_ignore_ascii_case(n))) {
        bail!("needs: no device reports {n:?}; known toolchains are {}", mito_proto::TOOLCHAINS.join(", "));
    }
    if spec.pty.is_some_and(|p| !(1..=1000).contains(&p.cols) || !(1..=1000).contains(&p.rows)) {
        bail!("pty cols and rows must be between 1 and 1000");
    }
    Ok(())
}

/// Device lost a job: run it again elsewhere if it has retries left.
fn lost(e: &mut JobEntry, now: i64, why: &str) {
    e.orphaned_ms = None;
    if e.cancel_requested {
        e.job.state = JobState::Cancelled;
        e.job.finished_ms = Some(now);
        e.job.pending_reason = None;
    } else if e.job.attempt <= e.job.spec.max_retries {
        e.job.attempt += 1;
        e.job.state = JobState::Queued;
        e.job.device_id = None;
        e.job.started_ms = None;
        e.job.changes = None;
        e.job.agent_session = None;
        e.job.summary = None;
        e.job.mem_now_mb = None;
        e.job.pending_reason = Some(format!("re-queued (attempt {}) because {why}", e.job.attempt));
    } else {
        e.job.state = JobState::Failed;
        e.job.finished_ms = Some(now);
        e.job.pending_reason = None;
        e.job.error = Some(format!("lost: {why}, and no retries are left"));
    }
}

fn owned<'a>(jobs: &'a mut HashMap<JobId, JobEntry>, job_id: &str, device_id: &str) -> Option<&'a mut JobEntry> {
    jobs.get_mut(job_id).filter(|e| e.job.state.is_active() && e.job.device_id.as_deref() == Some(device_id))
}

fn find_device<'a>(inner: &'a Inner, id_or_name: &str) -> Option<&'a DeviceEntry> {
    inner.devices.get(id_or_name).or_else(|| inner.devices.values().find(|d| d.info.name.eq_ignore_ascii_case(id_or_name)))
}

fn active_on(inner: &Inner, device_id: &str) -> Vec<ActiveJob> {
    inner
        .jobs
        .values()
        .filter(|e| e.job.state.is_active() && e.job.device_id.as_deref() == Some(device_id))
        .map(active_job)
        .collect()
}

fn active_job(e: &JobEntry) -> ActiveJob {
    ActiveJob {
        mem_mb: e.job.spec.resources.mem_mb,
        // A paused job keeps its memory but uses no CPU.
        cpu: if e.job.state == JobState::Paused { 0.0 } else { e.job.spec.resources.cpu },
        disk_mb: e.job.spec.resources.disk_mb,
        placed_ms: e.placed_ms,
    }
}

/// Every device as a placement candidate, in device-id order so that exact
/// ties always go the same way.
fn candidates(inner: &Inner) -> Vec<Candidate<'_>> {
    // One pass over the jobs, not one per device.
    let mut active: HashMap<&str, Vec<ActiveJob>> = HashMap::new();
    for e in inner.jobs.values().filter(|e| e.job.state.is_active()) {
        if let Some(d) = e.job.device_id.as_deref() {
            active.entry(d).or_default().push(active_job(e));
        }
    }
    let mut out: Vec<Candidate<'_>> = inner
        .devices
        .values()
        .map(|d| Candidate {
            info: &d.info,
            resources: &d.resources,
            online: d.conn.is_some(),
            draining: d.draining,
            active: active.remove(d.info.device_id.as_str()).unwrap_or_default(),
        })
        .collect();
    out.sort_by(|a, b| a.info.device_id.cmp(&b.info.device_id));
    out
}

fn view(inner: &Inner, d: &DeviceEntry) -> DeviceView {
    let c = Candidate {
        info: &d.info,
        resources: &d.resources,
        online: d.conn.is_some(),
        draining: d.draining,
        active: active_on(inner, &d.info.device_id),
    };
    let cap = scheduler::capacity(&c, now_ms());
    let mut running_jobs: Vec<JobId> = inner
        .jobs
        .values()
        .filter(|e| e.job.state.is_active() && e.job.device_id.as_deref() == Some(d.info.device_id.as_str()))
        .map(|e| e.job.id.clone())
        .collect();
    running_jobs.sort();
    DeviceView {
        info: d.info.clone(),
        resources: d.resources.clone(),
        online: d.conn.is_some(),
        draining: d.draining,
        last_seen_ms: d.last_seen_ms,
        connected_ms: d.connected_ms,
        running_jobs,
        reserved_mb: cap.committed_mb,
        schedulable_mb: if d.conn.is_some() { cap.schedulable_mb } else { 0 },
        schedulable_disk_mb: if d.conn.is_some() { cap.schedulable_disk_mb } else { None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coord() -> Arc<Coordinator> {
        Coordinator::new(Config { pair_throttle_ms: 0, ..Config::default() }).unwrap()
    }

    #[test]
    fn right_code_pairs_once() {
        let c = coord();
        let (code, _) = c.new_pairing_code(Role::Client);
        assert!(c.pair(&code, "phone").is_ok());
        assert!(c.pair(&code, "phone").is_err());
    }

    #[test]
    fn five_wrong_codes_kill_the_live_code() {
        let c = coord();
        let (code, _) = c.new_pairing_code(Role::Client);
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..5 {
            assert!(c.pair(wrong, "x").is_err());
        }
        assert!(c.pair(&code, "x").is_err());
    }

    #[test]
    fn four_wrong_codes_leave_it_alive() {
        let c = coord();
        let (code, _) = c.new_pairing_code(Role::Client);
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..4 {
            assert!(c.pair(wrong, "x").is_err());
        }
        assert!(c.pair(&code, "x").is_ok());
    }

    #[test]
    fn expired_code_fails() {
        let c = coord();
        let (code, _) = c.new_pairing_code(Role::Client);
        c.lock().pairing.as_mut().unwrap().expires_ms = now_ms() - 1;
        assert!(c.pair(&code, "x").is_err());
    }

    #[test]
    fn a_failed_attempt_throttles_the_next() {
        let c = Coordinator::new(Config::default()).unwrap();
        let (code, _) = c.new_pairing_code(Role::Client);
        let wrong = if code == "000000" { "000001" } else { "000000" };
        assert!(c.pair(wrong, "x").is_err());
        let err = c.pair(&code, "x").unwrap_err().to_string();
        assert!(err.contains("wait"), "{err}");
        // The throttled attempt was not counted against the code.
        assert_eq!(c.lock().pairing.as_ref().unwrap().failures, 1);
    }

    fn hello(token: &str, device_id: &str) -> WorkerMsg {
        WorkerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            token: token.into(),
            device: DeviceInfo {
                device_id: device_id.into(),
                name: device_id.into(),
                platform: mito_proto::Platform::Other,
                os_version: String::new(),
                arch: String::new(),
                hostname: String::new(),
                backends: vec![],
                agents: vec![],
                tags: vec![],
                max_concurrent_jobs: 1,
                reserve_mb: 0,
                worker_version: String::new(),
                remote_share: true,
                can_standby: false,
                toolchains: vec![],
                workspaces: false,
            },
            resources: Resources::default(),
            running_jobs: vec![],
            paused_jobs: vec![],
        }
    }

    fn paired(c: &Coordinator, role: Role) -> String {
        let (code, _) = c.new_pairing_code(role);
        c.pair(&code, "t").unwrap().token
    }

    #[test]
    fn tokens_are_stored_hashed_and_listed_without_secrets() {
        let c = coord();
        let tok = paired(&c, Role::Client);
        assert_eq!(c.token_role(&tok), Some(Role::Client));
        assert_eq!(c.token_role("nope"), None);
        assert!(c.lock().tokens.keys().all(|k| *k != tok));
        assert!(c.db().tokens().unwrap().iter().all(|t| t.0 != tok));
        let list = c.list_tokens();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id.len(), 8);
        assert!(!serde_json::to_string(&list).unwrap().contains(&tok));
    }

    #[test]
    fn revoking_a_token_removes_it_and_cuts_its_worker() {
        let c = coord();
        let tok = paired(&c, Role::Worker);
        let (tx, mut rx) = mpsc::unbounded_channel();
        c.worker_connected(hello(&tok, "dev1"), tx).unwrap();
        let id = c.list_tokens()[0].id.clone();
        c.revoke_token(&id).unwrap();
        assert_eq!(c.token_role(&tok), None);
        assert!(c.list_tokens().is_empty());
        let mut refused = false;
        while let Ok(m) = rx.try_recv() {
            refused |= matches!(m, CoordMsg::Refused { reason } if reason.contains("revoked"));
        }
        assert!(refused);
        assert!(c.revoke_token(&id).is_err());
    }

    #[test]
    fn a_device_belongs_to_the_token_that_registered_it() {
        let c = coord();
        let a = paired(&c, Role::Worker);
        let b = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        c.worker_connected(hello(&a, "dev"), tx).unwrap();
        let (tx, _rx2) = mpsc::unbounded_channel();
        let err = c.worker_connected(hello(&b, "dev"), tx).unwrap_err();
        assert_eq!(err.0, "this device id belongs to another token");
        // The owner is untouched and reconnects fine.
        let (tx, _rx3) = mpsc::unbounded_channel();
        assert!(c.worker_connected(hello(&a, "dev"), tx).is_ok());
    }

    #[test]
    fn forgetting_a_device_frees_its_id() {
        let c = coord();
        let a = paired(&c, Role::Worker);
        let b = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn) = c.worker_connected(hello(&a, "dev"), tx).unwrap();
        c.worker_disconnected("dev", conn);
        c.forget_device("dev").unwrap();
        let (tx, _rx2) = mpsc::unbounded_channel();
        assert!(c.worker_connected(hello(&b, "dev"), tx).is_ok());
    }

    #[test]
    fn an_unowned_device_is_claimed_by_the_first_token() {
        let c = coord();
        let a = paired(&c, Role::Worker);
        let b = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn) = c.worker_connected(hello(&a, "dev"), tx).unwrap();
        c.worker_disconnected("dev", conn);
        c.lock().devices.get_mut("dev").unwrap().owner = None; // as loaded from an old DB
        let (tx, _rx2) = mpsc::unbounded_channel();
        let (_, conn) = c.worker_connected(hello(&b, "dev"), tx).unwrap();
        c.worker_disconnected("dev", conn);
        let (tx, _rx3) = mpsc::unbounded_channel();
        assert!(c.worker_connected(hello(&a, "dev"), tx).is_err());
    }

    #[test]
    fn activity_follows_output_split_mid_line() {
        let c = coord();
        let tok = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (dev, conn) = c.worker_connected(hello(&tok, "dev"), tx).unwrap();
        let job = c.submit(JobSpec::shell("x")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        let line = crate::activity::FIXTURE.lines().nth(2).unwrap().to_string(); // a TodoWrite call
        let (a, b) = line.split_at(line.len() / 2);
        let send = |data: String| {
            let chunk = LogChunk { seq: 0, stream: Stream::Stdout, data, ts_ms: 0 };
            c.worker_message(&dev, conn, WorkerMsg::JobOutput { job_id: job.id.clone(), chunk });
        };
        send(a.to_string());
        assert!(c.job(&job.id).unwrap().activity.is_none());
        send(format!("{b}\n"));
        assert_eq!(c.job(&job.id).unwrap().activity.unwrap().now, "Using TodoWrite");
    }

    #[test]
    fn a_streamed_agent_run_leaves_a_session_and_a_summary() {
        let c = coord();
        let tok = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (dev, conn) = c.worker_connected(hello(&tok, "dev"), tx).unwrap();
        let job = c.submit(JobSpec::shell("x")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        let chunk = |data: String| LogChunk { seq: 0, stream: Stream::Stdout, data, ts_ms: 0 };
        for line in crate::activity::FIXTURE.lines() {
            c.worker_message(&dev, conn, WorkerMsg::JobOutput { job_id: job.id.clone(), chunk: chunk(format!("{line}\n")) });
        }
        let changes = mito_proto::JobChanges {
            summary: mito_proto::ChangeSummary { files: 2, insertions: 5, deletions: 1, too_large: false },
            ..Default::default()
        };
        c.worker_message(&dev, conn, WorkerMsg::JobChanges { job_id: job.id.clone(), changes: Box::new(changes) });
        let j = c.job(&job.id).unwrap();
        assert_eq!(j.agent_session.as_deref(), Some("5f0c2a9e-1b7d-4c3e-9a51-2d8f6b0e7c14"));
        let s = j.summary.unwrap();
        assert_eq!(s.text, "Created HELLO.md and updated README.");
        assert_eq!((s.files_changed, s.added, s.removed), (Some(2), Some(5), Some(1)));
        // And it survives a restart: the job body is what SQLite keeps.
        let stored = c.db().jobs().unwrap().into_iter().find(|x| x.id == job.id).unwrap();
        assert_eq!(stored.agent_session, j.agent_session);
    }

    #[test]
    fn telemetry_sets_each_running_jobs_memory() {
        let c = coord();
        let tok = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (dev, conn) = c.worker_connected(hello(&tok, "d1"), tx).unwrap();
        let job = c.submit(JobSpec::shell("true")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        let tele = |mem: Vec<mito_proto::JobMem>| WorkerMsg::Telemetry { resources: Resources::default(), running_jobs: vec![job.id.clone()], jobs_mem: mem };
        c.worker_message(&dev, conn, tele(vec![mito_proto::JobMem { job_id: job.id.clone(), mem_mb: 312 }]));
        assert_eq!(c.job(&job.id).unwrap().mem_now_mb, Some(312));
        // A job the worker stops listing has no current memory.
        c.worker_message(&dev, conn, tele(vec![]));
        assert_eq!(c.job(&job.id).unwrap().mem_now_mb, None);
        c.worker_message(&dev, conn, tele(vec![mito_proto::JobMem { job_id: job.id.clone(), mem_mb: 50 }]));
        c.worker_message(
            &dev,
            conn,
            WorkerMsg::JobExited { job_id: job.id.clone(), outcome: mito_proto::JobOutcome { reason: ExitReason::Exited, exit_code: Some(0), peak_mem_mb: Some(60), duration_ms: 1 } },
        );
        let done = c.job(&job.id).unwrap();
        assert_eq!((done.state, done.mem_now_mb), (JobState::Succeeded, None));
    }

    #[test]
    fn output_past_the_cap_is_replaced_by_one_marker() {
        let c = Coordinator::new(Config { log_cap_bytes: 100, ..Config::default() }).unwrap();
        let tok = paired(&c, Role::Worker);
        let (tx, _rx) = mpsc::unbounded_channel();
        let (dev, conn) = c.worker_connected(hello(&tok, "dev"), tx).unwrap();
        let job = c.submit(JobSpec::shell("echo hi")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        for _ in 0..10 {
            let chunk = LogChunk { seq: 0, stream: Stream::Stdout, data: "x".repeat(40), ts_ms: 0 };
            c.worker_message(&dev, conn, WorkerMsg::JobOutput { job_id: job.id.clone(), chunk });
        }
        let logs = c.logs(&job.id, None, 100).unwrap();
        // 40 + 40 + 40 crosses the cap; then one marker; nothing after.
        assert_eq!(logs.len(), 4, "{logs:?}");
        let last = logs.last().unwrap();
        assert_eq!(last.stream, Stream::System);
        assert!(last.data.starts_with("[output truncated: over "));
        let (_, marked) = c.db().log_usage(&job.id).unwrap();
        assert!(marked);
    }

    // ----- sessions -------------------------------------------------------

    fn agent_spec(agent: &str, prompt: &str) -> JobSpec {
        JobSpec::new(JobKind::Agent { agent: agent.into(), prompt: prompt.into(), args: vec![] })
    }

    /// An agent job that ran on `dev` and ended, after streaming the fixture.
    fn finished_agent(c: &Coordinator, dev: &str, conn: u64, spec: JobSpec, state: JobState) -> Job {
        let job = c.submit(spec).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.to_string());
        }
        for line in crate::activity::FIXTURE.lines() {
            let chunk = LogChunk { seq: 0, stream: Stream::Stdout, data: format!("{line}\n"), ts_ms: 0 };
            c.worker_message(dev, conn, WorkerMsg::JobOutput { job_id: job.id.clone(), chunk });
        }
        let outcome = mito_proto::JobOutcome {
            reason: mito_proto::ExitReason::Exited,
            exit_code: Some(if state == JobState::Succeeded { 0 } else { 1 }),
            peak_mem_mb: None,
            duration_ms: 1,
        };
        c.worker_message(dev, conn, WorkerMsg::JobExited { job_id: job.id.clone(), outcome });
        c.job(&job.id).unwrap()
    }

    fn one_device(c: &Coordinator) -> (String, u64) {
        let tok = paired(c, Role::Worker);
        let (tx, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        c.worker_connected(hello(&tok, "desktop"), tx).unwrap()
    }

    fn exited(c: &Coordinator, dev: &str, conn: u64, job_id: &str, code: i32) {
        let outcome = mito_proto::JobOutcome { reason: mito_proto::ExitReason::Exited, exit_code: Some(code), peak_mem_mb: None, duration_ms: 1 };
        c.worker_message(dev, conn, WorkerMsg::JobExited { job_id: job_id.to_string(), outcome });
    }

    #[test]
    fn a_job_stopped_for_memory_without_a_limit_blames_the_device() {
        let c = coord();
        let (dev, conn) = one_device(&c);
        let job = c.submit(JobSpec::shell("true")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&job.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        let outcome = mito_proto::JobOutcome { reason: ExitReason::MemoryExceeded, exit_code: Some(137), peak_mem_mb: Some(620), duration_ms: 1 };
        c.worker_message(&dev, conn, WorkerMsg::JobExited { job_id: job.id.clone(), outcome });
        // Over the share or out of memory altogether: the worker's log says which.
        assert_eq!(c.job(&job.id).unwrap().error.as_deref(), Some("stopped: its device ran short of memory"));
    }

    #[test]
    fn a_need_outside_the_known_toolchains_is_refused_up_front() {
        let c = coord();
        let mut typo = JobSpec::shell("true");
        typo.placement.needs = vec!["nodejs".into()];
        let err = format!("{:#}", c.submit(typo).unwrap_err());
        assert!(err.contains("nodejs") && err.contains("node, bun"), "{err}");
        let mut ok = JobSpec::shell("true");
        ok.placement.needs = vec!["Python".into()];
        assert!(c.submit(ok).is_ok());
        assert!(mito_proto::TOOLCHAINS.contains(&"git"));
    }

    fn running_private(c: &Coordinator, dev: &str) -> Job {
        let mut spec = JobSpec::shell("claude");
        spec.private = true;
        let job = c.submit(spec).unwrap();
        let mut inner = c.lock();
        let e = inner.jobs.get_mut(&job.id).unwrap();
        e.job.state = JobState::Running;
        e.job.device_id = Some(dev.to_string());
        e.job.clone()
    }

    fn say(c: &Coordinator, dev: &str, conn: u64, job: &str, text: &str) {
        let chunk = LogChunk { seq: 0, stream: Stream::Stdout, data: text.into(), ts_ms: 0 };
        c.worker_message(dev, conn, WorkerMsg::JobOutput { job_id: job.into(), chunk });
    }

    #[test]
    fn private_output_is_readable_while_running_and_never_stored() {
        let c = coord();
        let (dev, conn) = one_device(&c);
        let job = running_private(&c, &dev);
        let mut events = c.subscribe();
        say(&c, &dev, conn, &job.id, "Paste code here: ");
        say(&c, &dev, conn, &job.id, "abc123");
        let seen: Vec<String> = c.logs(&job.id, None, 100).unwrap().into_iter().map(|l| l.data).collect();
        assert_eq!(seen, ["Paste code here: ", "abc123"]);
        assert_eq!(c.logs(&job.id, Some(0), 100).unwrap().len(), 1, "after a seq, like the terminal's polling");
        assert!(c.db().logs(&job.id, None, 100).unwrap().is_empty(), "nothing on disk");
        let mut logs = 0;
        while let Ok(ev) = events.try_recv() {
            if let Event::Log { private, .. } = ev {
                assert!(private);
                logs += 1;
            }
        }
        assert_eq!(logs, 2);
    }

    #[test]
    fn private_output_is_dropped_when_the_job_ends() {
        let c = coord();
        let (dev, conn) = one_device(&c);
        let job = running_private(&c, &dev);
        say(&c, &dev, conn, &job.id, "https://claude.ai/oauth/authorize?code=x");
        exited(&c, &dev, conn, &job.id, 0);
        assert!(c.logs(&job.id, None, 100).unwrap().is_empty());
        assert!(c.lock().jobs.get(&job.id).is_none_or(|e| e.private_log.is_empty()));
    }

    #[test]
    fn a_failing_job_is_restarted_up_to_its_limit() {
        let c = coord();
        let (dev, conn) = one_device(&c);
        let mut spec = agent_spec("claude", "flaky");
        spec.restart_on_fail = 1;
        let j = finished_agent(&c, &dev, conn, spec, JobState::Failed);
        assert_eq!((j.state, j.restarts), (JobState::Queued, 1));
        assert!(j.pending_reason.unwrap().starts_with("restarted (1 of 1) because exited with code 1"));
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&j.id).unwrap();
            e.job.state = JobState::Running;
            e.job.device_id = Some(dev.clone());
        }
        exited(&c, &dev, conn, &j.id, 1);
        assert_eq!(c.job(&j.id).unwrap().state, JobState::Failed, "no restarts left");

        let mut too_many = agent_spec("claude", "x");
        too_many.restart_on_fail = mito_proto::MAX_RESTART_ON_FAIL + 1;
        assert!(c.submit(too_many).is_err());
    }

    #[test]
    fn agent_jobs_get_a_token_of_their_own_until_they_end() {
        let c = coord();
        let tok = paired(&c, Role::Worker);
        let (tx, mut rx) = mpsc::unbounded_channel();
        // A device with room and claude installed.
        let mut h = hello(&tok, "desktop");
        if let WorkerMsg::Hello { device, resources, .. } = &mut h {
            device.backends = vec![BackendKind::Process];
            device.agents = vec![mito_proto::AgentInfo { kind: "claude".into(), path: "/bin/claude".into() }];
            device.max_concurrent_jobs = 4;
            *resources = Resources { cpu_cores: 8, mem_total_mb: 32_000, mem_available_mb: 24_000, disk_total_mb: 100_000, disk_available_mb: 50_000, accepting: true, ..Default::default() };
        }
        let (dev, conn) = c.worker_connected(h, tx).unwrap();
        let start = |rx: &mut mpsc::UnboundedReceiver<CoordMsg>| loop {
            match rx.try_recv() {
                Ok(CoordMsg::StartJob { job_id, access, .. }) => break (job_id, access),
                Ok(_) => continue,
                Err(_) => panic!("no job was started"),
            }
        };

        let shell = c.submit(JobSpec::shell("make")).unwrap();
        c.tick(now_ms());
        assert_eq!(start(&mut rx), (shell.id.clone(), None), "only agents get one");
        exited(&c, &dev, conn, &shell.id, 0);

        let job = c.submit(agent_spec("claude", "hi")).unwrap();
        c.tick(now_ms());
        let (id, access) = start(&mut rx);
        let access = access.expect("an agent job's token");
        assert_eq!(id, job.id);
        assert_eq!(c.token_role(&access), Some(Role::Client));
        assert_eq!(c.token_job(&access).as_deref(), Some(job.id.as_str()));
        assert!(c.list_tokens().iter().all(|t| !t.name.starts_with(JOB_TOKEN_PREFIX)), "not listed with people's tokens");

        exited(&c, &dev, conn, &job.id, 0);
        c.tick(now_ms());
        assert_eq!(c.token_role(&access), None, "revoked once the job ended");
    }

    #[test]
    fn continuing_resumes_the_claude_session_on_the_same_device() {
        use crate::sessions::ContinueError;
        let c = coord();
        let (dev, conn) = one_device(&c);
        let first = finished_agent(&c, &dev, conn, agent_spec("claude", "write HELLO.md"), JobState::Succeeded);
        assert_eq!(first.agent_session.as_deref(), Some("5f0c2a9e-1b7d-4c3e-9a51-2d8f6b0e7c14"));

        let next = c.continue_job_allowing(&first.id, "now add tests", Some(300), &["Bash(npm *)".into()]).unwrap();
        let JobKind::Agent { args, .. } = &next.spec.kind else { panic!() };
        assert_eq!(args.last().unwrap(), "--allowedTools=Edit(./**),mcp__mito,Bash(npm *)");
        assert_eq!(next.state, JobState::Queued);
        assert_eq!(next.spec.continues.as_deref(), Some(first.id.as_str()));
        assert_eq!(next.spec.resume_session, first.agent_session);
        assert_eq!(next.spec.placement.device.as_deref(), Some("desktop"));
        assert_eq!(next.spec.limits.timeout_secs, Some(300));
        assert!(matches!(&next.spec.kind, JobKind::Agent { prompt, .. } if prompt == "now add tests"));

        // A second continue while the first is queued is refused, from any job in the chain.
        assert!(matches!(c.continue_job(&first.id, "again", None), Err(ContinueError::Conflict(_))));
        assert!(matches!(c.continue_job(&next.id, "again", None), Err(ContinueError::Conflict(m)) if m.contains("still queued")));
        assert_eq!(c.continue_job("nope", "x", None), Err(ContinueError::NotFound));
        assert!(matches!(c.continue_job(&first.id, "  ", None), Err(ContinueError::Invalid(_))));

        // The session lists as one item whose newest job is queued: not resumable now.
        let list = c.sessions(50);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].jobs, [first.id.clone(), next.id.clone()]);
        assert_eq!(list[0].state, JobState::Queued);
        assert!(!list[0].resumable);
    }

    #[test]
    fn agents_without_resume_get_the_summary_in_front_of_the_prompt() {
        use crate::sessions::ContinueError;
        let c = coord();
        let (dev, conn) = one_device(&c);
        // The stream is claude's, so a summary exists, but aider has no resume.
        let first = finished_agent(&c, &dev, conn, agent_spec("aider", "fix the bug"), JobState::Failed);
        assert!(first.summary.is_some());
        let next = c.continue_job(&first.id, "try again", None).unwrap();
        assert_eq!(next.spec.resume_session, None);
        let JobKind::Agent { prompt, .. } = &next.spec.kind else { panic!() };
        assert_eq!(prompt, "Earlier in this session:\nCreated HELLO.md and updated README.\n\nNow: try again");

        // Nothing to carry over: refused, not started blind.
        let (dev2, conn2) = one_device_named(&c, "laptop");
        let bare = c.submit(agent_spec("aider", "x")).unwrap();
        {
            let mut inner = c.lock();
            let e = inner.jobs.get_mut(&bare.id).unwrap();
            e.job.state = JobState::Succeeded;
            e.job.device_id = Some(dev2.clone());
        }
        let _ = conn2;
        assert!(matches!(c.continue_job(&bare.id, "go", None), Err(ContinueError::Conflict(m)) if m.contains("cannot be resumed")));
    }

    fn one_device_named(c: &Coordinator, name: &str) -> (String, u64) {
        let tok = paired(c, Role::Worker);
        let (tx, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        c.worker_connected(hello(&tok, name), tx).unwrap()
    }

    #[test]
    fn only_finished_agent_jobs_on_known_devices_continue() {
        use crate::sessions::ContinueError;
        let c = coord();
        let (dev, conn) = one_device(&c);
        let shell = c.submit(JobSpec::shell("echo")).unwrap();
        assert!(matches!(c.continue_job(&shell.id, "x", None), Err(ContinueError::Conflict(m)) if m.contains("only agent")));
        let queued = c.submit(agent_spec("claude", "x")).unwrap();
        assert!(matches!(c.continue_job(&queued.id, "x", None), Err(ContinueError::Conflict(m)) if m.contains("still queued")));

        let done = finished_agent(&c, &dev, conn, agent_spec("claude", "x"), JobState::Succeeded);
        assert!(c.sessions(50).iter().any(|s| s.id == done.id && s.resumable));
        c.worker_disconnected(&dev, conn);
        c.forget_device("desktop").unwrap();
        assert!(!c.sessions(50).iter().any(|s| s.id == done.id && s.resumable));
        assert!(matches!(c.continue_job(&done.id, "x", None), Err(ContinueError::Conflict(m)) if m.contains("device")));
    }

    #[test]
    fn a_session_item_has_the_documented_shape() {
        let c = coord();
        let (dev, conn) = one_device(&c);
        let mut spec = agent_spec("claude", "write HELLO.md");
        spec.group = Some("g1".into());
        let first = finished_agent(&c, &dev, conn, spec, JobState::Succeeded);
        let list = c.sessions(50);
        let mut v = serde_json::to_value(&list).unwrap();
        // Times and ids vary per run; pin them to compare the rest literally.
        let item = &mut v[0];
        assert_eq!(item["id"], first.id.as_str());
        item["id"] = "ROOT".into();
        item["jobs"] = serde_json::json!(["ROOT"]);
        item["started_at"] = "T0".into();
        item["updated_at"] = "T1".into();
        println!("{}", serde_json::to_string(&v[0]).unwrap());
        assert_eq!(
            v[0],
            serde_json::json!({
                "id": "ROOT", "title": "write HELLO.md", "agent": "claude", "device_id": "desktop", "device_name": "desktop",
                "state": "succeeded", "jobs": ["ROOT"], "started_at": "T0", "updated_at": "T1",
                "summary": { "text": "Created HELLO.md and updated README.", "turns": 6, "cost_usd": list[0].summary.as_ref().unwrap().cost_usd },
                "resumable": true, "group": "g1"
            })
        );
    }
}
