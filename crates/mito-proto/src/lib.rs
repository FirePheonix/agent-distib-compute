//! Mitochondria wire protocol.
//!
//! One set of types shared by the coordinator, every worker backend
//! (Linux, macOS, Windows, Android/Termux), the CLI, the MCP bridge and the
//! dashboards. Workers talk to the coordinator over a WebSocket carrying JSON
//! text frames of [`WorkerMsg`] / [`CoordMsg`]; clients use the HTTP API whose
//! bodies are the same types.
//!
//! Mitochondria never pools memory across machines: a job always runs as an
//! independent process on exactly one device and is placed where its memory
//! reservation fits.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod agents;
pub mod schedule;

/// Bumped whenever a message changes incompatibly.
pub mod workspace;

pub const PROTOCOL_VERSION: u32 = 1;

/// Default coordinator port (HTTP API, dashboard and worker WebSocket).
pub const DEFAULT_PORT: u16 = 7070;

/// UDP port coordinators announce themselves on, for zero-config LAN discovery.
pub const DISCOVERY_PORT: u16 = 47070;

/// Magic prefix of a discovery beacon datagram.
pub const DISCOVERY_MAGIC: &str = "MITO1";

/// `~/.mito`, where the CLI, worker and coordinator keep their state.
/// Before the rename it was `~/.weft`: that folder is moved here the first time.
pub fn home_dir() -> std::path::PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from);
    let home = home.unwrap_or_else(|| std::path::PathBuf::from("."));
    adopt_legacy(&home.join(".weft"), home.join(".mito"))
}

/// Returns `new`, first moving `old` there when only `old` exists: the folder
/// a program used when it was still called Weft. If the move fails (an old
/// copy still running holds the folder open), it keeps using `old`.
pub fn adopt_legacy(old: &std::path::Path, new: std::path::PathBuf) -> std::path::PathBuf {
    if new.exists() || !old.is_dir() {
        return new;
    }
    match std::fs::rename(old, &new) {
        Ok(()) => new,
        Err(_) => old.to_path_buf(),
    }
}

pub type JobId = String;
pub type DeviceId = String;

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    Android,
    Other,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Linux => "linux",
            Platform::Macos => "macos",
            Platform::Windows => "windows",
            Platform::Android => "android",
            Platform::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Platform> {
        Some(match s.to_ascii_lowercase().as_str() {
            "linux" => Platform::Linux,
            "macos" | "mac" | "darwin" => Platform::Macos,
            "windows" | "win" => Platform::Windows,
            "android" | "termux" => Platform::Android,
            "other" => Platform::Other,
            _ => return None,
        })
    }
}

/// How a worker can run a workload.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    /// A native child process in an isolated workspace directory.
    #[default]
    Process,
    /// A Docker container with the workspace mounted at /workspace.
    Docker,
    /// A Linux userland inside a directory (proot), for phones: the workspace
    /// is mounted at /workspace and the job sees an ordinary Ubuntu.
    LinuxBox,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Battery {
    pub percent: f32,
    pub charging: bool,
}

/// A point-in-time view of a device's capacity, sent every heartbeat.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Resources {
    pub cpu_cores: u32,
    /// Whole-device CPU usage, 0–100.
    pub cpu_usage: f32,
    pub mem_total_mb: u64,
    pub mem_available_mb: u64,
    pub disk_total_mb: u64,
    pub disk_available_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<Battery>,
    /// The worker's own policy verdict (battery saver, thermal, user pause…).
    /// The scheduler never places new work on a device that is not accepting.
    #[serde(default = "yes")]
    pub accepting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_accepting_reason: Option<String>,
    /// What the owner lets Mitochondria use here (the sharing sliders).
    #[serde(default)]
    pub share: Share,
    /// Memory the worker process itself uses (not its jobs).
    #[serde(default)]
    pub mito_mem_mb: u64,
    /// Agents installed here that aren't signed in (kinds only). Empty when
    /// all are, or when the worker can't tell: unknown never blocks a job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signed_out: Vec<String>,
}

/// The owner's limits on what Mitochondria may use on a device. Unset means "anything
/// above the device's own reserve". They travel with every heartbeat, so a
/// slider change takes effect within seconds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Share {
    /// Most memory Mitochondria's jobs may use together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_mb: Option<u64>,
    /// Most CPU cores Mitochondria's jobs may reserve together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<f32>,
    /// Most disk Mitochondria's workspaces may take up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_mb: Option<u64>,
    /// Disk Mitochondria's workspaces take up right now.
    #[serde(default)]
    pub disk_used_mb: u64,
}

/// Free memory always left alone on a device whose owner chose how much to
/// share, so the OS and the app in front never run dry.
pub const SHARE_FLOOR_MB: u64 = 768;

impl Share {
    /// Memory kept back for the device itself. Its reserve by default; once the
    /// owner picks an amount, that amount is their call and only a small floor
    /// stays free (a phone's reserve once hid most of a 2 GB share).
    pub fn kept_mb(&self, reserve_mb: u64) -> u64 {
        if self.mem_mb.is_some() { reserve_mb.min(SHARE_FLOOR_MB) } else { reserve_mb }
    }
}

fn yes() -> bool {
    true
}

/// An agent CLI (Claude Code, Codex, OpenCode…) found on the device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AgentInfo {
    pub kind: String,
    pub path: String,
}

/// Static description of a device, sent once when a worker connects.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub device_id: DeviceId,
    pub name: String,
    pub platform: Platform,
    pub os_version: String,
    pub arch: String,
    pub hostname: String,
    pub backends: Vec<BackendKind>,
    pub agents: Vec<AgentInfo>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub max_concurrent_jobs: u32,
    /// Memory the worker keeps free for the device itself (OS, UI, other apps).
    pub reserve_mb: u64,
    pub worker_version: String,
    /// Whether other devices may change this device's sharing limits
    /// (`PUT /api/devices/{id}/share`). Older workers allow it.
    #[serde(default = "yes")]
    pub remote_share: bool,
    /// Whether this device can keep a copy of the coordinator and take over
    /// when the main machine goes away (the desktop app's daemon can).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_standby: bool,
    /// Common toolchains found on the device (node, python, go...), with a
    /// bare version number. Empty when the device keeps this to itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolchains: Vec<Toolchain>,
    /// Whether it can work in a workspace (workers from 0.1.13 on).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspaces: bool,
}

/// A toolchain a device has: a name from the worker's fixed list and its version.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Toolchain {
    pub name: String,
    pub version: String,
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// What to run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobKind {
    /// Run a program directly with arguments (no shell).
    Command { program: String, #[serde(default)] args: Vec<String> },
    /// Run a script through the platform shell (`sh -c` / `cmd /C`).
    Shell { script: String },
    /// Run a CLI coding agent non-interactively with a prompt.
    Agent {
        agent: String,
        prompt: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

impl JobKind {
    pub fn summary(&self) -> String {
        match self {
            JobKind::Command { program, args } => {
                let mut s = program.clone();
                for a in args {
                    s.push(' ');
                    s.push_str(a);
                }
                s
            }
            JobKind::Shell { script } => script.clone(),
            JobKind::Agent { agent, prompt, .. } => format!("{agent}: {prompt}"),
        }
    }
}

/// Where the job runs on disk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkspaceSpec {
    /// A fresh, empty directory private to this job (default).
    #[default]
    Isolated,
    /// A fresh directory with a git repository cloned into it.
    Git { url: String, #[serde(default)] rev: Option<String> },
    /// An existing directory on the device (only if the worker allows it).
    Path { path: String },
}

/// `Git` urls that start with this name a workspace: a folder on the main
/// machine that the coordinator serves itself (see [`Workspace`]). Being a git
/// source, everything that knows repositories, older apps included, works with it.
pub const WORKSPACE_URL: &str = "mito:";

impl WorkspaceSpec {
    /// The workspace called `name`.
    pub fn named(name: &str) -> WorkspaceSpec {
        WorkspaceSpec::Git { url: format!("{WORKSPACE_URL}{name}"), rev: None }
    }

    /// The workspace's name, if this is one.
    pub fn name(&self) -> Option<&str> {
        match self {
            WorkspaceSpec::Git { url, .. } => url.strip_prefix(WORKSPACE_URL),
            _ => None,
        }
    }
}

/// Lowercase letters, digits and dashes: it becomes a folder name on every device.
pub fn valid_workspace_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
}

/// A folder on the main machine, with one or more projects, that jobs on every
/// device work on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Workspace {
    pub name: String,
    pub path: String,
    /// The projects in it; empty when it is one project itself.
    #[serde(default)]
    pub projects: Vec<String>,
    /// The folder (or its `MITO.md`) isn't there any more.
    #[serde(default)]
    pub missing: bool,
    /// Finished jobs whose changes haven't been put into the folder.
    #[serde(default)]
    pub waiting: u32,
    /// Changes go into the folder by themselves when a job succeeds.
    #[serde(default)]
    pub auto: bool,
}

/// What one job changed in a workspace.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WorkspaceChange {
    pub job_id: JobId,
    pub title: String,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub finished_ms: Option<i64>,
    pub changes: ChangeSummary,
    /// When its changes were put into the folder.
    #[serde(default)]
    pub applied_ms: Option<i64>,
    /// What else happened to them: undone, combined by another job, or why
    /// they didn't go in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Nothing is left to decide about them (undone or combined).
    #[serde(default)]
    pub closed: bool,
}

/// Capacity the scheduler reserves on the chosen device for this job.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ResourceRequest {
    pub mem_mb: u64,
    #[serde(default = "one")]
    pub cpu: f32,
    /// Disk the job's workspace is expected to need (0: not stated).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub disk_mb: u64,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

fn one() -> f32 {
    1.0
}

impl Default for ResourceRequest {
    fn default() -> Self {
        ResourceRequest { mem_mb: 256, cpu: 1.0, disk_mb: 0 }
    }
}

/// Hard limits the worker enforces.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Kill the job's whole process tree if its resident memory exceeds this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mem_mb: Option<u64>,
}

/// Constraints on which device may run the job.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Placement {
    /// Device id or name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Toolchains the device must have (`node`, `python`...), by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JobSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: JobKind,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables to remove from the worker's environment (e.g. an API key that
    /// would override an agent's own login).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset_env: Vec<String>,
    #[serde(default)]
    pub workspace: WorkspaceSpec,
    #[serde(default)]
    pub resources: ResourceRequest,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub placement: Placement,
    #[serde(default)]
    pub backend: BackendKind,
    /// Container image, for the Docker backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// How many times to re-run the job elsewhere if its device is lost.
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    /// The orchestrator session that submitted this job (groups threads in Loom).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The job that spawned this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<JobId>,
    /// Run in a pseudo-terminal of this size, so full-screen programs work
    /// and input can be sent to the job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty: Option<PtySize>,
    /// The job this one continues: same device, same workspace, and the
    /// agent's session resumed when it supports that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<JobId>,
    /// The agent session to resume. Set by the coordinator, not by clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_session: Option<String>,
    /// How many times to run the job again when it fails (exits non-zero or
    /// cannot start). Separate from `max_retries`, which covers a lost device.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub restart_on_fail: u32,
    /// Its output is never stored: kept in memory while it runs, for its own
    /// watchers only, and dropped when it ends (e.g. a sign-in terminal).
    #[serde(default, skip_serializing_if = "is_false")]
    pub private: bool,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Most times a failing job is run again.
pub const MAX_RESTART_ON_FAIL: u32 = 5;

/// The toolchains a worker looks for and a job may ask for in `needs`.
pub const TOOLCHAINS: &[&str] = &[
    "node", "bun", "deno", "python", "rust", "go", "java", "dotnet", "ruby", "php", "gcc", "clang", "cmake", "docker", "git",
];

/// The size of a job's terminal, in character cells.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

fn default_retries() -> u32 {
    2
}

impl JobSpec {
    pub fn shell(script: impl Into<String>) -> JobSpec {
        JobSpec::new(JobKind::Shell { script: script.into() })
    }

    pub fn new(kind: JobKind) -> JobSpec {
        JobSpec {
            name: None,
            kind,
            env: BTreeMap::new(),
            unset_env: Vec::new(),
            workspace: WorkspaceSpec::Isolated,
            resources: ResourceRequest::default(),
            limits: Limits::default(),
            placement: Placement::default(),
            backend: BackendKind::Process,
            image: None,
            max_retries: default_retries(),
            group: None,
            parent: None,
            pty: None,
            continues: None,
            resume_session: None,
            restart_on_fail: 0,
            private: false,
        }
    }

    /// The agent CLI this job needs on the device, if any.
    pub fn required_agent(&self) -> Option<&str> {
        match &self.kind {
            JobKind::Agent { agent, .. } => Some(agent),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Waiting for a device with room.
    Queued,
    /// Sent to a worker, not yet confirmed started.
    Assigned,
    Running,
    /// Frozen in place on its device (memory kept, no CPU) until resumed.
    Paused,
    /// Its device dropped off; waiting for it to come back before re-queuing.
    Orphaned,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    /// Killed for exceeding `limits.max_mem_mb`.
    MemoryExceeded,
}

impl JobState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Succeeded | JobState::Failed | JobState::Cancelled | JobState::TimedOut | JobState::MemoryExceeded
        )
    }

    /// Occupies capacity on a device.
    pub fn is_active(self) -> bool {
        matches!(self, JobState::Assigned | JobState::Running | JobState::Paused | JobState::Orphaned)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Assigned => "assigned",
            JobState::Running => "running",
            JobState::Paused => "paused",
            JobState::Orphaned => "orphaned",
            JobState::Succeeded => "succeeded",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
            JobState::TimedOut => "timed_out",
            JobState::MemoryExceeded => "memory_exceeded",
        }
    }

    pub fn parse(s: &str) -> Option<JobState> {
        Some(match s {
            "queued" => JobState::Queued,
            "assigned" => JobState::Assigned,
            "running" => JobState::Running,
            "paused" => JobState::Paused,
            "orphaned" => JobState::Orphaned,
            "succeeded" => JobState::Succeeded,
            "failed" => JobState::Failed,
            "cancelled" => JobState::Cancelled,
            "timed_out" => JobState::TimedOut,
            "memory_exceeded" => JobState::MemoryExceeded,
            _ => return None,
        })
    }
}

/// A job as the coordinator tracks it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub spec: JobSpec,
    pub state: JobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    /// 1 on the first run, incremented on every re-run after a lost device.
    pub attempt: u32,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_mem_mb: Option<u64>,
    /// Why it is still queued (no device fits, all busy…), for humans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_reason: Option<String>,
    /// What it changed in its git workspace (git workspaces only); the patch
    /// itself is at `/api/jobs/{id}/changes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangeSummary>,
    /// Memory the job uses right now; set while it runs, cleared when it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_now_mb: Option<u64>,
    /// What an agent job is doing right now, from its event stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    /// The agent's own session id, captured from its output; what a
    /// continuation resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
    /// How an agent job ended, in the agent's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<JobSummary>,
    /// Times it was run again after failing (see `JobSpec::restart_on_fail`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub restarts: u32,
}

/// One orchestrator session and every job it started: `JobSpec::group`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RunView {
    pub id: String,
    /// The orchestrating agent, as its MCP client named itself ("claude-code").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Where the orchestrator runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The orchestrator's own job, when it is itself running under mito.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_job: Option<JobId>,
    /// Whether the orchestrator is still there: a recent heartbeat, or its
    /// own job still active.
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    pub started_ms: i64,
    pub queued: u32,
    pub running: u32,
    pub succeeded: u32,
    pub failed: u32,
    pub cancelled: u32,
    /// Messages to the orchestrator nobody has read yet.
    pub unread: u32,
    /// Its jobs, oldest first.
    pub jobs: Vec<JobId>,
}

/// What `mito mcp` reports every few seconds while its session is open.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct RunHeartbeat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Set when the orchestrator is itself a mito job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<JobId>,
}

/// An agent in a run, as its peers see it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Peer {
    /// The job id, or `orchestrator` for an orchestrator that is not a job.
    pub id: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// A job's state (`running`, `succeeded`…), or `alive` / `stopped` for
    /// an orchestrator that is not a job.
    pub state: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<JobId>,
}

/// A message between agents of a run (agent to agent, across devices).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    pub id: u64,
    pub run: String,
    /// The sender: a job id, `orchestrator`, or `user`.
    pub from: String,
    /// The recipient: a job id, `orchestrator`, or `run` for everyone.
    pub to: String,
    pub text: String,
    pub sent_ms: i64,
}

/// `POST /api/runs/{run}/messages`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SendMessage {
    pub from: String,
    pub to: String,
    pub text: String,
}

/// Longest message, in characters.
pub const MESSAGE_MAX_CHARS: usize = 16_000;

/// What an agent job came to: its final message and the size of its work.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct JobSummary {
    /// The agent's final message, at most [`SUMMARY_MAX_CHARS`] characters.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_changed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

/// A chain of agent jobs that continue one another, as `GET /api/sessions`
/// lists it. Optional values are `null`, not left out, so UIs can rely on the keys.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    /// The id of the first job.
    pub id: JobId,
    /// The first prompt, at most 120 characters.
    pub title: String,
    pub agent: String,
    pub device_id: Option<DeviceId>,
    pub device_name: Option<String>,
    /// The state of the newest job.
    pub state: JobState,
    /// Job ids, oldest first.
    pub jobs: Vec<JobId>,
    /// RFC 3339, UTC.
    pub started_at: String,
    pub updated_at: String,
    /// The newest summary in the chain.
    pub summary: Option<JobSummary>,
    /// The newest job is finished, its device is known, and the agent can
    /// resume the session or a summary exists to carry over.
    pub resumable: bool,
    pub group: Option<String>,
}

/// Longest summary text kept.
pub const SUMMARY_MAX_CHARS: usize = 2000;

/// A live summary of an agent's work, shown in Loom.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Activity {
    /// Plain-language current step, e.g. "Editing README.md".
    pub now: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub at_ms: i64,
}

/// Size of a job's changes, shown with the job.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ChangeSummary {
    pub files: u32,
    pub insertions: u64,
    pub deletions: u64,
    /// The patch was too large to keep; only this summary and the stat are.
    #[serde(default, skip_serializing_if = "is_false")]
    pub too_large: bool,
}

impl ChangeSummary {
    pub fn is_empty(&self) -> bool {
        self.files == 0
    }
}

impl std::fmt::Display for ChangeSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return write!(f, "no files changed");
        }
        write!(f, "{} file{} changed, +{} -{}", self.files, if self.files == 1 { "" } else { "s" }, self.insertions, self.deletions)?;
        if self.too_large { write!(f, " (patch too large to keep)") } else { Ok(()) }
    }
}

/// Everything a job changed in its git workspace, relative to the commit it
/// was cloned at: edits, new and deleted files, and anything it committed.
/// Files its `.gitignore` excludes are left out.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct JobChanges {
    /// The commit the workspace was cloned at; the patch applies on top of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub summary: ChangeSummary,
    /// `git diff --stat`.
    pub stat: String,
    /// `git diff --binary`, ready for `git apply`. Empty when `too_large`.
    pub patch: String,
    /// `patch` is base64 because the diff was not valid UTF-8.
    #[serde(default, skip_serializing_if = "is_false")]
    pub base64: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
    /// Messages from the worker itself (workspace setup, kills…).
    System,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LogChunk {
    pub seq: u64,
    pub stream: Stream,
    pub data: String,
    pub ts_ms: i64,
}

/// Why a job's process ended.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExitReason {
    Exited,
    Cancelled,
    TimedOut,
    MemoryExceeded,
    SpawnFailed { message: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JobOutcome {
    pub reason: ExitReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_mem_mb: Option<u64>,
    pub duration_ms: u64,
}

impl JobOutcome {
    pub fn final_state(&self) -> JobState {
        match &self.reason {
            ExitReason::Exited if self.exit_code == Some(0) => JobState::Succeeded,
            ExitReason::Exited => JobState::Failed,
            ExitReason::Cancelled => JobState::Cancelled,
            ExitReason::TimedOut => JobState::TimedOut,
            ExitReason::MemoryExceeded => JobState::MemoryExceeded,
            ExitReason::SpawnFailed { .. } => JobState::Failed,
        }
    }
}

// ---------------------------------------------------------------------------
// Worker <-> coordinator messages
// ---------------------------------------------------------------------------

/// Worker → coordinator.
// Messages are built, sent once and dropped; boxing the large variant buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerMsg {
    /// First frame on every connection, including reconnections.
    Hello {
        protocol: u32,
        token: String,
        device: DeviceInfo,
        resources: Resources,
        /// Jobs still alive on this device (they survive a lost connection).
        running_jobs: Vec<JobId>,
        /// Those of them that are paused.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paused_jobs: Vec<JobId>,
    },
    Telemetry {
        resources: Resources,
        running_jobs: Vec<JobId>,
        /// What each running job uses right now.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        jobs_mem: Vec<JobMem>,
    },
    JobStarted {
        job_id: JobId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    JobOutput {
        job_id: JobId,
        chunk: LogChunk,
    },
    JobExited {
        job_id: JobId,
        outcome: JobOutcome,
    },
    /// What a job in a git workspace changed, sent just before `JobExited`.
    /// Coordinators that predate it ignore it.
    JobChanges {
        job_id: JobId,
        changes: Box<JobChanges>,
    },
    /// The job was frozen (`paused: true`) or let go again.
    JobPaused {
        job_id: JobId,
        paused: bool,
    },
    /// The worker cannot take this job (full, wrong backend…); re-queue it.
    JobRejected {
        job_id: JobId,
        reason: String,
    },
    /// The answer to `CoordMsg::Clean`. Coordinators that predate it ignore it.
    CleanReport {
        request_id: String,
        items: Vec<CleanItem>,
        report: CleanReport,
    },
}

/// Something Mitochondria keeps on a device that can be cleared without losing work.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum CleanKind {
    /// Workspaces of jobs that have ended.
    Workspaces,
    /// Left-over change snapshots.
    Snapshots,
    /// The Linux box's apt, npm and pip caches.
    BoxPackages,
    /// The Linux box's `/tmp`.
    BoxTmp,
}

impl CleanKind {
    pub const ALL: [CleanKind; 4] = [CleanKind::Workspaces, CleanKind::Snapshots, CleanKind::BoxPackages, CleanKind::BoxTmp];

    pub fn as_str(self) -> &'static str {
        match self {
            CleanKind::Workspaces => "workspaces",
            CleanKind::Snapshots => "snapshots",
            CleanKind::BoxPackages => "box-packages",
            CleanKind::BoxTmp => "box-tmp",
        }
    }

    pub fn parse(s: &str) -> Option<CleanKind> {
        CleanKind::ALL.into_iter().find(|k| k.as_str() == s.trim())
    }
}

/// How much of one kind of cache there is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CleanItem {
    pub kind: CleanKind,
    pub mb: u64,
    /// Can't be cleared right now (a job is using it).
    #[serde(default)]
    pub in_use: bool,
}

/// What a cleaning freed (or, for a dry run, would free).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct CleanReport {
    pub freed_mb: u64,
    /// Kinds left alone, each with the reason.
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// What `POST /api/devices/{id}/clean` takes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct CleanRequest {
    /// Empty means every kind.
    #[serde(default)]
    pub kinds: Vec<CleanKind>,
    #[serde(default)]
    pub dry_run: bool,
}

/// What it answers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CleanResponse {
    pub items: Vec<CleanItem>,
    #[serde(flatten)]
    pub report: CleanReport,
}

/// Coordinator → worker.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoordMsg {
    Welcome {
        heartbeat_ms: u64,
        coordinator_version: String,
    },
    /// The handshake failed; the worker should not retry with the same token.
    Refused { reason: String },
    /// This device is the standby: with `token` it may pull copies of the
    /// coordinator's database (`GET /api/replica`) and take over if the main
    /// machine goes away. `None`: it no longer is.
    Standby { token: Option<String> },
    /// Where to look for the coordinator if this address stops answering,
    /// in order (the standby, once it has taken over).
    Fallbacks { addrs: Vec<String> },
    StartJob {
        job_id: JobId,
        attempt: u32,
        spec: JobSpec,
        /// A client token for this job alone, so an agent job can use mito
        /// itself (revoked when the job ends). Agent jobs only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<String>,
    },
    CancelJob { job_id: JobId },
    /// Freeze a running job in place (its memory stays, its CPU is freed).
    PauseJob { job_id: JobId },
    ResumeJob { job_id: JobId },
    /// Stop tracking a job the coordinator no longer owns (it finished or
    /// moved elsewhere while this device was offline); kill it if alive.
    DropJob { job_id: JobId },
    /// Measure (`dry_run`) or clear this device's caches. Workers that
    /// predate it ignore it.
    Clean {
        request_id: String,
        kinds: Vec<CleanKind>,
        #[serde(default)]
        dry_run: bool,
    },
    /// Change this device's sharing limits (from another of the owner's
    /// devices). Workers that predate it ignore it.
    SetShare { share: Share },
    /// Keystrokes for a job running in a terminal.
    JobInput { job_id: JobId, data: String },
    /// The terminal's window changed size.
    JobResize { job_id: JobId, cols: u16, rows: u16 },
}

/// One running job's memory use, reported in telemetry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JobMem {
    pub job_id: JobId,
    pub mem_mb: u64,
}

// ---------------------------------------------------------------------------
// Client API
// ---------------------------------------------------------------------------

/// A device as the API presents it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DeviceView {
    pub info: DeviceInfo,
    pub resources: Resources,
    pub online: bool,
    pub draining: bool,
    pub last_seen_ms: i64,
    pub connected_ms: Option<i64>,
    pub running_jobs: Vec<JobId>,
    /// Memory reserved by jobs placed on this device.
    pub reserved_mb: u64,
    /// What the scheduler could still place here right now.
    pub schedulable_mb: u64,
    /// Disk the scheduler could still promise to jobs here (None: unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedulable_disk_mb: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ClusterSummary {
    pub devices_online: u32,
    pub devices_total: u32,
    pub cpu_cores: u32,
    pub mem_total_mb: u64,
    pub mem_available_mb: u64,
    pub mem_reserved_mb: u64,
    pub jobs_queued: u32,
    pub jobs_running: u32,
    pub jobs_finished: u32,
    pub coordinator_version: String,
    /// Other addresses of this network's coordinator, to try in order when
    /// this one stops answering (the standby).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<String>,
    /// The device chosen as standby, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standby: Option<String>,
    /// This is the standby, serving because the main machine went away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub serving_as_standby: bool,
}

/// `POST /api/standby`: choose the device that takes over when the main
/// machine goes away (`None` for no standby).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SetStandby {
    pub device: Option<String>,
}

/// Live events for dashboards, CLIs and agents (`GET /api/events`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Device { device: Box<DeviceView> },
    Job { job: Box<Job> },
    Log {
        job_id: JobId,
        chunk: LogChunk,
        /// From a private job: only that job's own watchers get it.
        #[serde(default, skip_serializing_if = "is_false")]
        private: bool,
    },
}

impl Event {
    /// Whether a watcher of `job` (or of everything, when `None`) gets it.
    pub fn visible_to(&self, job: Option<&str>) -> bool {
        let (about, private) = match self {
            Event::Job { job } => (job.id.as_str(), false),
            Event::Log { job_id, private, .. } => (job_id.as_str(), *private),
            Event::Device { .. } => return job.is_none(),
        };
        match job {
            Some(want) => about == want,
            None => !private,
        }
    }
}

/// Body of `POST /api/agents`: the short way to spawn a coding agent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AgentRequest {
    pub agent: String,
    pub prompt: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset_env: Vec<String>,
}

impl AgentRequest {
    pub fn into_spec(self) -> JobSpec {
        let mut spec = JobSpec::new(JobKind::Agent { agent: self.agent.clone(), prompt: self.prompt, args: self.args });
        spec.name = Some(format!("{} agent", self.agent));
        spec.env = self.env;
        spec.unset_env = self.unset_env;
        spec.placement.device = self.device;
        spec.workspace = match self.repo {
            Some(url) => WorkspaceSpec::Git { url, rev: None },
            None => WorkspaceSpec::Isolated,
        };
        spec.resources.mem_mb = self.mem_mb.unwrap_or_else(|| agents::default_mem_mb(&self.agent));
        spec.limits.timeout_secs = self.timeout_secs;
        // Agent runs can have side effects (git push, deploy), so a lost
        // device must not silently re-run them. Shell/command jobs keep the
        // global default of 2; callers wanting retries set `spec.max_retries`.
        spec.max_retries = 0;
        spec
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PairRequest {
    pub code: String,
    #[serde(default)]
    pub client_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PairResponse {
    pub token: String,
    #[serde(default = "Role::default_client")]
    pub role: Role,
    /// For codes made for the Mitochondria desktop app: a second, worker-only token
    /// for the worker it runs, so one code makes a laptop both a controller
    /// and a compute node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_token: Option<String>,
}

/// What a token may do.
///
/// - `Admin`: everything, including minting pairing codes, draining and
///   forgetting devices.
/// - `Client`: submit, watch and control jobs and agents (a phone, the CLI,
///   an agent over MCP). Cannot add or manage devices.
/// - `Worker`: may only connect as a worker; no access to the HTTP API.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Client,
    Worker,
}

impl Role {
    pub fn default_client() -> Role {
        Role::Client
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Client => "client",
            Role::Worker => "worker",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "admin" => Some(Role::Admin),
            "client" => Some(Role::Client),
            "worker" => Some(Role::Worker),
            _ => None,
        }
    }

    /// May this token call the HTTP API at all?
    pub fn can_use_api(self) -> bool {
        matches!(self, Role::Admin | Role::Client)
    }

    /// May this token join the cluster as a worker?
    pub fn can_work(self) -> bool {
        matches!(self, Role::Admin | Role::Worker)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_chosen_share_keeps_only_the_floor() {
        let mut s = super::Share::default();
        assert_eq!(s.kept_mb(2491), 2491);
        s.mem_mb = Some(2048);
        assert_eq!(s.kept_mb(2491), super::SHARE_FLOOR_MB);
        assert_eq!(s.kept_mb(512), 512);
    }

    #[test]
    fn private_output_stays_off_the_network_stream() {
        let chunk = super::LogChunk { seq: 0, stream: super::Stream::Stdout, data: "code".into(), ts_ms: 0 };
        let private = super::Event::Log { job_id: "j".into(), chunk: chunk.clone(), private: true };
        assert!(!private.visible_to(None));
        assert!(private.visible_to(Some("j")));
        assert!(!private.visible_to(Some("k")));
        let open = super::Event::Log { job_id: "j".into(), chunk, private: false };
        assert!(open.visible_to(None));
        assert!(!open.visible_to(Some("k")));
        assert!(!serde_json::to_string(&open).unwrap().contains("private"));
    }

    #[test]
    fn older_messages_have_no_sign_in_or_private_fields() {
        let r: super::Resources = serde_json::from_str(
            r#"{"cpu_cores":4,"cpu_usage":1.0,"mem_total_mb":8,"mem_available_mb":4,"disk_total_mb":1,"disk_available_mb":1}"#,
        )
        .unwrap();
        assert!(r.signed_out.is_empty());
        let spec: super::JobSpec = serde_json::from_str(r#"{"kind":{"type":"shell","script":"id"}}"#).unwrap();
        assert!(!spec.private);
        assert!(!serde_json::to_string(&spec).unwrap().contains("private"));
        assert!(!serde_json::to_string(&r).unwrap().contains("signed_out"));
    }

    #[test]
    fn device_info_from_an_older_worker_has_no_toolchains() {
        let old = r#"{"device_id":"d","name":"n","platform":"linux","os_version":"","arch":"x86_64","hostname":"h","backends":[],"agents":[],"max_concurrent_jobs":1,"reserve_mb":512,"worker_version":"0.1.0"}"#;
        let info: super::DeviceInfo = serde_json::from_str(old).unwrap();
        assert!(info.toolchains.is_empty());
        let with = super::DeviceInfo { toolchains: vec![super::Toolchain { name: "node".into(), version: "22.12.0".into() }], ..info };
        let back: super::DeviceInfo = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back.toolchains, with.toolchains);
    }

    #[test]
    fn the_old_folder_moves_over_once() {
        let root = std::env::temp_dir().join(format!("mito-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (old, new) = (root.join("old"), root.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("cli.json"), "{}").unwrap();

        assert_eq!(super::adopt_legacy(&old, new.clone()), new);
        assert!(new.join("cli.json").exists() && !old.exists());

        // Once moved, a new old folder is left alone.
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(super::adopt_legacy(&old, new.clone()), new);
        assert!(old.exists());

        // Nothing to move: the new folder is used.
        let other = root.join("fresh");
        assert_eq!(super::adopt_legacy(&root.join("absent"), other.clone()), other);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn old_specs_without_group_still_parse() {
        let old = r#"{"kind":{"type":"shell","script":"true"}}"#;
        let spec: JobSpec = serde_json::from_str(old).unwrap();
        assert_eq!((spec.group.clone(), spec.parent.clone()), (None, None));
        let mut spec = JobSpec::shell("true");
        spec.group = Some("mcp-h-1".into());
        spec.parent = Some("abc".into());
        let back: JobSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
        assert_eq!(back.group.as_deref(), Some("mcp-h-1"));
        assert_eq!(back.parent.as_deref(), Some("abc"));
        assert!(!serde_json::to_string(&JobSpec::shell("x")).unwrap().contains("group"));
    }

    use super::*;

    #[test]
    fn old_telemetry_without_jobs_mem_parses() {
        let old = r#"{"type":"telemetry","resources":{"cpu_cores":2,"cpu_usage":1.0,"mem_total_mb":100,"mem_available_mb":50,"disk_total_mb":1,"disk_available_mb":1},"running_jobs":["j1"]}"#;
        match serde_json::from_str::<WorkerMsg>(old).unwrap() {
            WorkerMsg::Telemetry { jobs_mem, resources, .. } => {
                assert!(jobs_mem.is_empty());
                assert_eq!(resources.mito_mem_mb, 0);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn old_device_info_allows_remote_share() {
        let old = r#"{"device_id":"d","name":"n","platform":"linux","os_version":"","arch":"","hostname":"","backends":[],"agents":[],"max_concurrent_jobs":1,"reserve_mb":1,"worker_version":"0.1.2"}"#;
        let d: DeviceInfo = serde_json::from_str(old).unwrap();
        assert!(d.remote_share);
    }

    #[test]
    fn worker_msg_roundtrip_is_tagged() {
        let m = WorkerMsg::JobRejected { job_id: "j1".into(), reason: "full".into() };
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains(r#""type":"job_rejected""#));
        assert_eq!(serde_json::from_str::<WorkerMsg>(&s).unwrap(), m);
    }

    #[test]
    fn session_fields_are_optional_both_ways() {
        let spec = JobSpec::shell("x");
        let json = serde_json::to_string(&spec).unwrap();
        assert!(!json.contains("continues") && !json.contains("resume_session"));
        let mut spec = JobSpec::shell("x");
        spec.continues = Some("j1".into());
        spec.resume_session = Some("s1".into());
        let back: JobSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
        assert_eq!(back, spec);
        let s: JobSummary = serde_json::from_str(r#"{"text":"done"}"#).unwrap();
        assert_eq!(s, JobSummary { text: "done".into(), ..Default::default() });
        assert_eq!(serde_json::to_string(&s).unwrap(), r#"{"text":"done"}"#);
    }

    #[test]
    fn minimal_spec_gets_defaults() {
        let spec: JobSpec = serde_json::from_str(r#"{"kind":{"type":"shell","script":"echo hi"}}"#).unwrap();
        assert_eq!(spec.resources.mem_mb, 256);
        assert_eq!(spec.workspace, WorkspaceSpec::Isolated);
        assert_eq!(spec.backend, BackendKind::Process);
        assert_eq!(spec.max_retries, 2);
    }

    #[test]
    fn backend_names_on_the_wire() {
        let name = |b: BackendKind| serde_json::to_string(&b).unwrap();
        assert_eq!(name(BackendKind::Process), "\"process\"");
        assert_eq!(name(BackendKind::Docker), "\"docker\"");
        assert_eq!(name(BackendKind::LinuxBox), "\"linuxbox\"");
        let spec: JobSpec = serde_json::from_str(r#"{"kind":{"type":"shell","script":"id"},"backend":"linuxbox"}"#).unwrap();
        assert_eq!(spec.backend, BackendKind::LinuxBox);
    }

    #[test]
    fn outcome_maps_to_state() {
        let o = |reason, code| JobOutcome { reason, exit_code: code, peak_mem_mb: None, duration_ms: 1 };
        assert_eq!(o(ExitReason::Exited, Some(0)).final_state(), JobState::Succeeded);
        assert_eq!(o(ExitReason::Exited, Some(3)).final_state(), JobState::Failed);
        assert_eq!(o(ExitReason::MemoryExceeded, None).final_state(), JobState::MemoryExceeded);
        assert!(JobState::MemoryExceeded.is_terminal());
        assert!(JobState::Orphaned.is_active());
    }

    #[test]
    fn agent_request_builds_git_workspace() {
        let req = AgentRequest {
            agent: "claude".into(),
            prompt: "fix the tests".into(),
            args: vec![],
            device: Some("laptop".into()),
            repo: Some("https://example.com/r.git".into()),
            mem_mb: None,
            timeout_secs: Some(600),
            env: BTreeMap::new(),
            unset_env: vec![],
        };
        let spec = req.into_spec();
        assert_eq!(spec.max_retries, 0);
        assert_eq!(spec.required_agent(), Some("claude"));
        assert!(matches!(spec.workspace, WorkspaceSpec::Git { .. }));
        assert_eq!(spec.resources.mem_mb, agents::default_mem_mb("claude"));
        assert_eq!(spec.placement.device.as_deref(), Some("laptop"));
    }
}
