//! Running one job: workspace, process, output streaming, limits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{mpsc, watch};
use mito_proto::{BackendKind, ExitReason, JobKind, JobOutcome, JobSpec, LogChunk, Stream, WorkerMsg, WorkspaceSpec, agents, now_ms};

use crate::platform;
use crate::telemetry::ProcSnapshot;

#[derive(Clone)]
pub struct ExecCtx {
    pub data_dir: PathBuf,
    pub out: mpsc::UnboundedSender<WorkerMsg>,
    pub procs: watch::Receiver<Arc<ProcSnapshot>>,
    /// Agent kind -> executable.
    pub agents: HashMap<String, PathBuf>,
    pub allow_path_workspaces: bool,
    pub linux_box: Option<crate::linuxbox::BoxConfig>,
    /// Set for agent jobs the coordinator gave a token: they run as cells.
    pub cell: Option<crate::cell::Cell>,
    /// Where workspaces come from; none before the worker is connected.
    pub source: Option<crate::copies::Source>,
}

#[derive(Clone)]
struct Emitter {
    job_id: String,
    seq: Arc<AtomicU64>,
    out: mpsc::UnboundedSender<WorkerMsg>,
}

impl Emitter {
    fn emit(&self, stream: Stream, data: impl Into<String>) {
        let chunk = LogChunk { seq: self.seq.fetch_add(1, Ordering::Relaxed), stream, data: data.into(), ts_ms: now_ms() };
        let _ = self.out.send(WorkerMsg::JobOutput { job_id: self.job_id.clone(), chunk });
    }
}

/// Why the worker stops a running job early.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// Cancelled by a user, or dropped by the coordinator.
    Cancel,
    /// Mitochondria's jobs together went over the memory this device shares, and
    /// this job was the one furthest over its reservation.
    OverShare { used_mb: u64, share_mb: u64 },
}

/// What the worker can tell a running job.
#[derive(Debug, Clone, PartialEq)]
pub enum JobCtl {
    Stop(Stop),
    Pause,
    Resume,
    /// Keystrokes for a job in a terminal.
    Input(String),
    /// The terminal's window changed size.
    Resize { cols: u16, rows: u16 },
}

/// The job's main process: an ordinary child, or one in a pseudo-terminal.
enum Proc {
    Std(tokio::process::Child),
    Pty(crate::pty::PtyProc),
}

impl Proc {
    async fn wait(&mut self) -> Option<i32> {
        match self {
            Proc::Std(c) => c.wait().await.ok().and_then(|s| s.code()),
            Proc::Pty(p) => p.wait().await,
        }
    }

    async fn kill(&mut self) {
        match self {
            Proc::Std(c) => {
                let _ = c.kill().await;
            }
            Proc::Pty(p) => p.kill(),
        }
    }
}

/// A job id is safe to use as a directory and container name: 1-64 characters
/// of `[A-Za-z0-9_-]`, not starting with `-` (it would read as a flag).
pub fn valid_job_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Replace anything a job id may not contain, so even a bad id stays one path component.
fn sanitize_job_id(id: &str) -> String {
    let s: String = id.chars().take(64).map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let s = s.trim_start_matches('-');
    if s.is_empty() { "invalid".to_string() } else { format!("bad-{s}") }
}

/// Removes a cell's private files (they hold the job's token) when the job ends.
struct CellFiles(PathBuf);

impl Drop for CellFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn workspace_dir(data_dir: &Path, job_id: &str) -> PathBuf {
    debug_assert!(valid_job_id(job_id), "invalid job id {job_id:?}");
    let name = if valid_job_id(job_id) { job_id.to_string() } else { sanitize_job_id(job_id) };
    data_dir.join("workspaces").join(name)
}

/// The worker's own configuration variables (every `env = "MITO_..."` in
/// main.rs, plus the ones read elsewhere). Jobs run arbitrary code and must
/// not inherit the pairing token or other settings.
pub const WORKER_ENV: &[&str] = &[
    "MITO_TOKEN",
    "MITO_TOKEN_FILE",
    "MITO_PAIR",
    "MITO_COORDINATOR",
    "MITO_WORKER_DIR",
    "MITO_PROOT",
    "MITO_PROOT_LOADER",
    "MITO_BOX_DIR",
    "MITO_BATTERY_FILE",
];

/// Remove the worker's variables from a job's environment. Call before
/// applying `spec.env`, so a job can still set its own.
fn scrub_worker_env(cmd: &mut tokio::process::Command) {
    for k in WORKER_ENV {
        cmd.env_remove(k);
    }
}

/// Run a job to completion. `cancel` fires to stop it early.
pub async fn run(job_id: String, attempt: u32, spec: JobSpec, ctx: ExecCtx, mut ctl: mpsc::UnboundedReceiver<JobCtl>) -> JobOutcome {
    let started = Instant::now();
    let em = Emitter { job_id: job_id.clone(), seq: Arc::new(AtomicU64::new(0)), out: ctx.out.clone() };
    let fail = |message: String| JobOutcome {
        reason: ExitReason::SpawnFailed { message },
        exit_code: None,
        peak_mem_mb: None,
        duration_ms: started.elapsed().as_millis() as u64,
    };

    if !valid_job_id(&job_id) {
        let msg = "invalid job id: must be 1-64 characters of letters, digits, '_' or '-', not starting with '-'".to_string();
        em.emit(Stream::System, format!("{msg}\n"));
        return fail(msg);
    }

    // On a phone with the Linux box, work that needs Ubuntu goes inside it.
    let mut spec = spec;
    if let Some(b) = ctx.linux_box.as_ref().filter(|b| b.is_installed()) {
        let boxed: Vec<String> = b.agents().into_iter().map(|(k, _)| k).collect();
        let on_host = |a: &str| ctx.agents.contains_key(&a.to_ascii_lowercase()) || platform::which(a).is_some();
        let host_has_agent = match &spec.kind {
            JobKind::Agent { agent, .. } => on_host(agent),
            _ => false,
        };
        if goes_in_box(&spec, host_has_agent, &boxed, platform::which("git").is_some()) {
            spec.backend = BackendKind::LinuxBox;
        }
    }

    let ws = match prepare_workspace(&job_id, &spec, &ctx, &em).await {
        Ok(ws) => ws,
        Err(e) => {
            em.emit(Stream::System, format!("workspace setup failed: {e}\n"));
            return fail(e);
        }
    };

    let keeps_session = matches!(spec.kind, JobKind::Agent { .. }) && !matches!(spec.workspace, WorkspaceSpec::Path { .. });
    if keeps_session {
        crate::workspaces::touch_session(&ws);
    }

    // Record the fresh clone before any job code runs, to report what the job changed.
    let baseline = if matches!(spec.workspace, WorkspaceSpec::Git { .. }) {
        // In the box, its own git does it (the phone has none).
        let inside = ctx.linux_box.as_ref().filter(|_| spec.backend == BackendKind::LinuxBox);
        match crate::changes::Baseline::record(&ctx.data_dir, &job_id, &ws, inside).await {
            Ok(b) => Some(b),
            Err(e) => {
                em.emit(Stream::System, format!("changes will not be recorded: {e}\n"));
                None
            }
        }
    } else {
        None
    };

    let results = crate::cell::results_brief(&spec.workspace, baseline.is_some());

    // An agent job with a token runs as a cell: mito wired in, and the brief.
    let cell_dir = crate::cell::Cell::dir(&ctx.data_dir, &job_id);
    let mut cell_env = Vec::new();
    let spec = match (&ctx.cell, &spec.kind) {
        // Its settings would point at files and a mito on the phone, outside the
        // box, so it only hears how its work goes back.
        (_, JobKind::Agent { .. }) if spec.backend == BackendKind::LinuxBox => {
            crate::cell::tell(spec, format!("You were started by Mitochondria on another of the user's devices, and nobody is watching to answer questions.\n{results}"))
        }
        (Some(cell), JobKind::Agent { agent, .. }) => match cell.prepare(&cell_dir, agent) {
            Ok(env) => {
                cell_env = cell.env();
                cell_env.extend(env);
                cell.adjust(spec, &cell_dir, &results)
            }
            Err(e) => {
                em.emit(Stream::System, format!("runs without mito: could not write its settings: {e}\n"));
                spec
            }
        },
        _ => spec,
    };
    let _cell_files = CellFiles(cell_dir);

    let cmd = match build_command(&job_id, &spec, &ws, &ctx) {
        Ok(c) => c,
        Err(e) => {
            em.emit(Stream::System, format!("{e}\n"));
            return fail(e);
        }
    };
    // A kernel-enforced memory cap a little above the job's limit (Docker
    // applies its own --memory).
    let cap_mb = spec.limits.max_mem_mb.filter(|_| spec.backend == BackendKind::Process).map(platform::kernel_cap_mb);
    // Inside the Linux box the workspace is /workspace, not its path on the host.
    let ws_env = if spec.backend == BackendKind::LinuxBox { PathBuf::from("/workspace") } else { ws.clone() };
    let (mut cmd, scoped) = match cap_mb {
        Some(cap) => platform::memory_scope(cmd, cap),
        None => (cmd, false),
    };
    scrub_worker_env(&mut cmd);
    for k in &spec.unset_env {
        cmd.env_remove(k);
    }
    cmd.current_dir(&ws);
    if spec.pty.is_some() {
        cmd.env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
    }
    for (k, v) in &cell_env {
        // The job's own variables win.
        if !spec.env.contains_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.envs(&spec.env)
        .env("MITO_JOB_ID", &job_id)
        .env("MITO_ATTEMPT", attempt.to_string())
        .env("MITO_WORKSPACE", &ws_env);

    // Before it starts: a job can be killed for memory before its first sample.
    let oom_before = crate::cgroup::oom_kills();
    let (mut child, guard, readers) = if let Some(size) = spec.pty {
        // The terminal gives the job its own stdin, stdout and stderr (one stream).
        let emit = em.clone();
        let p = match crate::pty::spawn(cmd.as_std(), size.cols, size.rows, move |t| emit.emit(Stream::Stdout, t)) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("could not start: {e}");
                em.emit(Stream::System, format!("{msg}\n"));
                return fail(msg);
            }
        };
        let guard = platform::adopt_process(p.pid, p.raw_handle, cap_mb, scoped);
        (Proc::Pty(p), guard, [None, None])
    } else {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Starts suspended on Windows; `adopt` resumes it once it is in its Job Object.
        platform::prepare_job(&mut cmd);
        let mut c = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("could not start: {e}");
                em.emit(Stream::System, format!("{msg}\n"));
                return fail(msg);
            }
        };
        let guard = platform::adopt(&c, cap_mb, scoped);
        let readers = [
            c.stdout.take().map(|s| tokio::spawn(pump(s, Stream::Stdout, em.clone()))),
            c.stderr.take().map(|s| tokio::spawn(pump(s, Stream::Stderr, em.clone()))),
        ];
        (Proc::Std(c), guard, readers)
    };
    let pid = match &child {
        Proc::Std(c) => c.id().unwrap_or(0),
        Proc::Pty(p) => p.pid,
    };
    let _ = ctx.out.send(WorkerMsg::JobStarted { job_id: job_id.clone(), pid: Some(pid) });
    em.emit(Stream::System, format!("started pid {pid} in {}\n", ws.display()));

    // The timeout counts running time only: the clock stops while paused.
    let timeout = spec.limits.timeout_secs.map(Duration::from_secs);
    let mut remaining = timeout;
    let mut running_since = Instant::now();
    let mut paused = false;
    let deadline = tokio::time::sleep(remaining.unwrap_or(Duration::from_secs(10 * 365 * 86_400)));
    tokio::pin!(deadline);
    let mut procs = ctx.procs.clone();
    let mut peak = 0u64;

    let (reason, exit_code) = loop {
        tokio::select! {
            code = child.wait() => {
                break (ExitReason::Exited, code);
            }
            c = ctl.recv() => {
                let why = match c {
                    Some(JobCtl::Input(data)) => {
                        if let Proc::Pty(p) = &child {
                            p.write(&data);
                        }
                        continue;
                    }
                    Some(JobCtl::Resize { cols, rows }) => {
                        if let Proc::Pty(p) = &child {
                            p.resize(cols, rows);
                        }
                        continue;
                    }
                    Some(JobCtl::Pause) | Some(JobCtl::Resume) => {
                        let freeze = c == Some(JobCtl::Pause);
                        if freeze == paused {
                            continue;
                        }
                        if !set_frozen(&job_id, &spec, &guard, freeze).await {
                            em.emit(Stream::System, format!("could not {} the process tree\n", if freeze { "pause" } else { "resume" }));
                            continue;
                        }
                        paused = freeze;
                        if freeze {
                            remaining = remaining.map(|r| r.saturating_sub(running_since.elapsed()));
                            em.emit(Stream::System, "paused\n");
                        } else {
                            running_since = Instant::now();
                            if let Some(r) = remaining {
                                deadline.as_mut().reset(tokio::time::Instant::now() + r);
                            }
                            em.emit(Stream::System, "resumed\n");
                        }
                        let _ = ctx.out.send(WorkerMsg::JobPaused { job_id: job_id.clone(), paused });
                        continue;
                    }
                    Some(JobCtl::Stop(s)) => s,
                    None => Stop::Cancel,
                };
                if let Stop::OverShare { used_mb, share_mb } = why {
                    em.emit(Stream::System, format!(
                        "Mitochondria's jobs here are using {used_mb} MB, over the {share_mb} MB this device shares, \
                         and this job is the furthest over its reservation; stopping the process tree\n"
                    ));
                    stop(&job_id, &spec, pid, &guard, &mut child).await;
                    break (ExitReason::MemoryExceeded, None);
                }
                em.emit(Stream::System, "cancelled; stopping the process tree\n");
                stop(&job_id, &spec, pid, &guard, &mut child).await;
                break (ExitReason::Cancelled, None);
            }
            _ = &mut deadline, if timeout.is_some() && !paused => {
                em.emit(Stream::System, format!("timed out after {}s; stopping the process tree\n", timeout.unwrap_or_default().as_secs()));
                stop(&job_id, &spec, pid, &guard, &mut child).await;
                break (ExitReason::TimedOut, None);
            }
            changed = procs.changed() => {
                if changed.is_err() { continue; }
                let used = procs.borrow().job_mem_mb(pid, &guard.member_pids());
                peak = peak.max(used);
                if let Some(max) = spec.limits.max_mem_mb
                    && used > max {
                        match cap_mb {
                            // The kernel already refused it memory; it is on its way out.
                            Some(cap) if guard.kernel_refused() => em.emit(
                                Stream::System,
                                format!("hit its kernel memory cap of {cap} MB (limit {max} MB); stopping the process tree\n"),
                            ),
                            _ => em.emit(Stream::System, format!("using {used} MB, over its {max} MB limit; stopping the process tree\n")),
                        }
                        stop(&job_id, &spec, pid, &guard, &mut child).await;
                        break (ExitReason::MemoryExceeded, None);
                    }
            }
        }
    };

    let reason = match (reason, cap_mb) {
        (ExitReason::Exited, Some(cap)) if guard.hit_kernel_limit(exit_code, peak) => {
            em.emit(Stream::System, format!("hit its kernel memory cap of {cap} MB\n"));
            ExitReason::MemoryExceeded
        }
        (ExitReason::Exited, _) if crate::cgroup::device_oom(exit_code, oom_before, crate::cgroup::oom_kills()) => {
            em.emit(Stream::System, "this device ran out of memory and the kernel stopped the job\n");
            ExitReason::MemoryExceeded
        }
        (r, _) => r,
    };
    // Background processes the job left behind end with it; then let the
    // readers drain what was written.
    guard.end();
    for r in readers.into_iter().flatten() {
        let _ = tokio::time::timeout(Duration::from_secs(3), r).await;
    }
    if let Proc::Pty(p) = &mut child {
        p.drain().await;
    }
    if let Some(b) = baseline {
        report_changes(&job_id, &spec, b, &ws, &reason, exit_code, &em, &ctx.out).await;
    }
    if keeps_session {
        crate::workspaces::touch_session(&ws);
    }
    JobOutcome {
        reason,
        exit_code,
        peak_mem_mb: (peak > 0).then_some(peak),
        duration_ms: started.elapsed().as_millis() as u64,
    }
}

/// Compare the workspace with its baseline and send the result ahead of the
/// job's exit, with a line in its log saying what changed.
#[allow(clippy::too_many_arguments)]
async fn report_changes(
    job_id: &str,
    spec: &JobSpec,
    baseline: crate::changes::Baseline,
    ws: &Path,
    reason: &ExitReason,
    exit_code: Option<i32>,
    em: &Emitter,
    out: &mpsc::UnboundedSender<WorkerMsg>,
) {
    let changes = match baseline.collect(ws).await {
        Ok(c) => c,
        Err(e) => {
            em.emit(Stream::System, format!("could not record the job's changes: {e}\n"));
            return;
        }
    };
    if changes.summary.is_empty() {
        // An agent that exits 0 having changed nothing was often denied
        // permission to edit, which agents report as success.
        if matches!(spec.kind, JobKind::Agent { .. }) && *reason == ExitReason::Exited && exit_code == Some(0) {
            em.emit(Stream::System, "the agent changed no files; if it was asked to edit, check that it had permission to\n");
        }
    } else {
        em.emit(Stream::System, format!("changes: {} (mito diff {job_id})\n", changes.summary));
    }
    let _ = out.send(WorkerMsg::JobChanges { job_id: job_id.to_string(), changes: Box::new(changes) });
}

async fn set_frozen(job_id: &str, spec: &JobSpec, guard: &platform::JobGuard, frozen: bool) -> bool {
    if spec.backend == BackendKind::Docker {
        let mut c = tokio::process::Command::new("docker");
        c.args([if frozen { "pause" } else { "unpause" }, &container_name(job_id)]).stdout(Stdio::null()).stderr(Stdio::null());
        platform::prepare(&mut c);
        return c.status().await.is_ok_and(|s| s.success());
    }
    guard.set_frozen(frozen)
}

async fn stop(job_id: &str, spec: &JobSpec, pid: u32, guard: &platform::JobGuard, child: &mut Proc) {
    if spec.backend == BackendKind::Docker {
        let mut c = tokio::process::Command::new("docker");
        c.args(["kill", &container_name(job_id)]).stdout(Stdio::null()).stderr(Stdio::null());
        platform::prepare(&mut c);
        let _ = c.status().await;
    }
    if pid != 0 {
        platform::kill_tree(pid).await;
    }
    // Kill the whole group while the leader is still unreaped, so its pid (and
    // so its group id) can't have been reused by an unrelated process yet.
    guard.end_unreaped();
    child.kill().await;
}

async fn pump(mut src: impl AsyncRead + Unpin, stream: Stream, em: Emitter) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match src.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        let (text, rest) = split_utf8(&pending);
        if !text.is_empty() {
            em.emit(stream, text);
        }
        pending = rest;
    }
    if !pending.is_empty() {
        em.emit(stream, String::from_utf8_lossy(&pending).into_owned());
    }
}

/// Text decodable so far, plus an incomplete trailing UTF-8 sequence to keep.
fn split_utf8(bytes: &[u8]) -> (String, Vec<u8>) {
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), Vec::new()),
        Err(e) if e.error_len().is_none() => {
            let cut = e.valid_up_to();
            (String::from_utf8_lossy(&bytes[..cut]).into_owned(), bytes[cut..].to_vec())
        }
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), Vec::new()),
    }
}

async fn prepare_workspace(job_id: &str, spec: &JobSpec, ctx: &ExecCtx, em: &Emitter) -> Result<PathBuf, String> {
    if let WorkspaceSpec::Path { path } = &spec.workspace {
        if !ctx.allow_path_workspaces {
            return Err("this worker does not allow jobs in existing directories".into());
        }
        let p = PathBuf::from(path);
        return if p.is_dir() { Ok(p) } else { Err(format!("{path} is not a directory")) };
    }
    if let Some(parent) = &spec.continues {
        // A continuation runs where its parent ran, with the files as they were left.
        let root = ctx.data_dir.join("workspaces");
        let Some(ws) = valid_job_id(parent).then(|| crate::workspaces::resolve(&root, parent)).flatten() else {
            return Err(format!("the workspace of {parent} is gone from this device (cleaned?)"));
        };
        crate::workspaces::link(&root, job_id, &ws);
        em.emit(Stream::System, format!("continuing {parent} in its workspace\n"));
        return Ok(ws);
    }
    let ws = workspace_dir(&ctx.data_dir, job_id);
    if ws.exists() {
        // A previous attempt of this job ran here; start clean.
        let _ = tokio::fs::remove_dir_all(&ws).await;
    }
    tokio::fs::create_dir_all(&ws).await.map_err(|e| format!("cannot create {}: {e}", ws.display()))?;

    if let Some(name) = spec.workspace.name() {
        let source = ctx.source.as_ref().ok_or("not connected to the main computer")?;
        let inside = ctx.linux_box.as_ref().filter(|_| spec.backend == BackendKind::LinuxBox);
        let how = crate::copies::checkout(&ctx.data_dir, name, job_id, &ws, source, inside).await?;
        em.emit(Stream::System, format!("workspace {name}: {how}\n"));
    } else if let WorkspaceSpec::Git { url, rev } = &spec.workspace {
        let (clone, checkout) = git_args(url, rev.as_deref())?;
        em.emit(Stream::System, format!("cloning {url}\n"));
        // In the box, its own git clones (the phone has none).
        let inside = ctx.linux_box.as_ref().filter(|_| spec.backend == BackendKind::LinuxBox);
        git(&ws, &clone, inside).await?;
        if let Some(checkout) = checkout {
            git(&ws, &checkout, inside).await?;
        }
    }
    Ok(ws)
}

/// How long one git operation may take before it is abandoned.
const GIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The `git clone` (and optional `git checkout`) arguments for a job's
/// repository. Values from the job spec never become options: they may not
/// start with `-`, and `--` ends option parsing before them.
fn git_args(url: &str, rev: Option<&str>) -> Result<(Vec<String>, Option<Vec<String>>), String> {
    let bad = |v: &str| v.is_empty() || v.starts_with('-') || v.contains(['\0', '\n']);
    if bad(url) {
        return Err(format!("refusing git url {url:?}"));
    }
    if let Some(r) = rev
        && bad(r)
    {
        return Err(format!("refusing git revision {r:?}"));
    }
    let mut clone: Vec<String> = vec!["clone".into(), "--quiet".into()];
    if rev.is_none() {
        clone.extend(["--depth".into(), "1".into()]);
    }
    clone.extend(["--".into(), url.into(), ".".into()]);
    // `--` after the revision makes git read it as a revision, never a path.
    let checkout = rev.map(|r| vec!["checkout".to_string(), "--quiet".into(), r.into(), "--".into()]);
    Ok((clone, checkout))
}

/// Only these transports may be used by git, including for submodules. A
/// whitelist (rather than blocking `ext::` and `fd::`) means transports we
/// don't know about are refused too; `ext::` runs arbitrary commands.
const GIT_ALLOWED_PROTOCOLS: &str = "https:http:ssh:git:file";

/// Whether a job on a phone runs inside its Linux box: an agent installed only
/// there, a terminal (so it has Ubuntu and the agents), or a repository job
/// when the phone has no git. Plain commands stay on the phone, and a job
/// that picked its backend keeps it.
fn goes_in_box(spec: &JobSpec, host_has_agent: bool, box_agents: &[String], host_git: bool) -> bool {
    if spec.backend != BackendKind::Process {
        return false;
    }
    let agent = match &spec.kind {
        JobKind::Agent { agent, .. } => Some(agent),
        _ => None,
    };
    if let Some(a) = agent {
        return !host_has_agent && box_agents.iter().any(|b| b.eq_ignore_ascii_case(a));
    }
    spec.pty.is_some() || (matches!(spec.workspace, WorkspaceSpec::Git { .. }) && !host_git)
}

async fn git(dir: &Path, args: &[String], inside: Option<&crate::linuxbox::BoxConfig>) -> Result<(), String> {
    let mut c = match inside {
        Some(b) => {
            let mut argv = vec!["git".to_string()];
            argv.extend(args.iter().cloned());
            b.argv_command(&argv, dir)?
        }
        None => {
            let mut c = tokio::process::Command::new("git");
            c.args(args);
            c
        }
    };
    c.current_dir(dir)
        .stdin(Stdio::null())
        .env("GIT_ALLOW_PROTOCOL", GIT_ALLOWED_PROTOCOLS)
        // A private repository fails instead of waiting for a password.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .kill_on_drop(true);
    platform::prepare(&mut c);
    let out = match tokio::time::timeout(GIT_TIMEOUT, c.output()).await {
        Ok(r) => r.map_err(|e| format!("git is not available: {e}"))?,
        Err(_) => return Err(format!("git {} timed out after {} minutes", args[0], GIT_TIMEOUT.as_secs() / 60)),
    };
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("git {} failed: {}", args[0], String::from_utf8_lossy(&out.stderr).trim()))
    }
}

pub fn container_name(job_id: &str) -> String {
    format!("mito-{}", if valid_job_id(job_id) { job_id.to_string() } else { sanitize_job_id(job_id) })
}

/// Can `path` be mounted with `-v {path}:/workspace`? A ':' after an optional
/// Windows drive letter would be read as the mount's target or options.
pub fn docker_mountable(path: &str) -> bool {
    let b = path.as_bytes();
    let rest = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { &path[2..] } else { path };
    !rest.contains(':')
}

/// `docker run` arguments for a containerised job.
pub fn docker_args(job_id: &str, spec: &JobSpec, ws: &Path) -> Vec<String> {
    let mut a = vec![
        "run".to_string(),
        "--rm".into(),
    ];
    if spec.pty.is_some() {
        a.push("-it".into());
    }
    a.extend([
        "--name".into(),
        container_name(job_id),
        "-v".into(),
        format!("{}:/workspace", ws.display()),
        "-w".into(),
        "/workspace".into(),
    ]);
    if let Some(m) = spec.limits.max_mem_mb {
        a.extend(["--memory".into(), format!("{m}m")]);
    }
    a.extend(["--cpus".into(), format!("{}", spec.resources.cpu.max(0.1))]);
    for (k, v) in &spec.env {
        a.extend(["-e".into(), format!("{k}={v}")]);
    }
    a.push(spec.image.clone().unwrap_or_default());
    match &spec.kind {
        JobKind::Command { program, args } => {
            a.push(program.clone());
            a.extend(args.iter().cloned());
        }
        JobKind::Shell { script } => a.extend(["sh".into(), "-c".into(), script.clone()]),
        JobKind::Agent { agent, prompt, args } => {
            a.push(agent.clone());
            a.extend(agent_args(spec, agent, prompt, args));
        }
    }
    a
}

/// The agent's arguments.
fn agent_args(spec: &JobSpec, agent: &str, prompt: &str, args: &[String]) -> Vec<String> {
    agents::job_args(spec, agent, prompt, args)
}

fn build_command(job_id: &str, spec: &JobSpec, ws: &Path, ctx: &ExecCtx) -> Result<tokio::process::Command, String> {
    if spec.backend == BackendKind::Docker {
        let mut c = tokio::process::Command::new("docker");
        c.args(docker_args(job_id, spec, ws));
        return Ok(c);
    }
    if spec.backend == BackendKind::LinuxBox {
        let b = ctx.linux_box.as_ref().filter(|b| b.is_installed()).ok_or("the Linux box isn't installed on this device")?;
        return b.command(spec, ws);
    }
    Ok(match &spec.kind {
        JobKind::Command { program, args } => {
            let mut c = tokio::process::Command::new(program);
            c.args(args);
            c
        }
        JobKind::Shell { script } if spec.pty.is_some() => platform::shell_command_plain(script),
        JobKind::Shell { script } => platform::shell_command(script),
        JobKind::Agent { agent, prompt, args } => {
            let exe = ctx
                .agents
                .get(&agent.to_ascii_lowercase())
                .cloned()
                .or_else(|| platform::which(agent))
                .ok_or_else(|| format!("{agent} is not installed on this device"))?;
            // npm installs agents on Windows as .cmd shims; run what they point at.
            let shim = platform::npm_shim(&exe);
            let batch = shim.is_none() && exe.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
            let mut c = match shim {
                Some((program, pre)) => {
                    let mut c = tokio::process::Command::new(program);
                    c.args(pre);
                    c
                }
                None => tokio::process::Command::new(&exe),
            };
            let mut argv = agent_args(spec, agent, prompt, args);
            if batch {
                // A batch file can't be handed a line break; spaces keep the meaning.
                for a in &mut argv {
                    if a.contains('\n') {
                        *a = a.replace("\r\n", " ").replace('\n', " ");
                    }
                }
            }
            c.args(argv);
            c
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(kind: &str) -> JobSpec {
        JobSpec { kind: JobKind::Agent { agent: kind.into(), prompt: "hi".into(), args: vec![] }, ..JobSpec::shell("") }
    }

    #[test]
    fn an_agent_only_in_the_box_runs_there() {
        let boxed = ["claude".to_string()];
        assert!(goes_in_box(&agent("claude"), false, &boxed, false));
        assert!(!goes_in_box(&agent("claude"), true, &boxed, false), "installed on the phone itself");
        assert!(!goes_in_box(&agent("codex"), false, &boxed, false), "not in the box either");
    }

    #[test]
    fn terminals_and_repositories_use_the_box() {
        let mut term = JobSpec::shell("claude");
        term.pty = Some(mito_proto::PtySize { cols: 80, rows: 24 });
        assert!(goes_in_box(&term, false, &[], false));
        let mut repo = JobSpec::shell("npm test");
        repo.workspace = WorkspaceSpec::Git { url: "https://example.com/r.git".into(), rev: None };
        assert!(goes_in_box(&repo, false, &[], false), "the phone has no git of its own");
        assert!(!goes_in_box(&repo, false, &[], true));
        assert!(!goes_in_box(&JobSpec::shell("uptime"), false, &[], false), "a plain command stays on the phone");
    }

    #[test]
    fn a_job_that_chose_a_backend_keeps_it() {
        let mut d = agent("claude");
        d.backend = BackendKind::Docker;
        assert!(!goes_in_box(&d, false, &["claude".to_string()], false));
    }

    #[test]
    fn job_ids_are_checked() {
        for ok in ["j", "abc", "3f2b8c1e-5d4a-4b7e-9c1a-0123456789ab", "a_b-c", &"a".repeat(64)] {
            assert!(valid_job_id(ok), "{ok}");
        }
        for bad in ["../x", "/abs", "a/b", "a\\b", "..", ".", "", "-rf", "a b", "a:b", &"a".repeat(65), "é"] {
            assert!(!valid_job_id(bad), "{bad}");
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn workspace_dir_stays_inside_even_for_bad_ids() {
        let d = workspace_dir(Path::new("/d"), "../x");
        assert_eq!(d.parent(), Some(Path::new("/d/workspaces")));
    }

    #[test]
    fn sanitized_names_are_one_component() {
        for id in ["../x", "/abs", "..", "", "-rf"] {
            let n = sanitize_job_id(id);
            assert!(valid_job_id(&n), "{n}");
            assert_ne!(n, id);
        }
        assert!(valid_job_id(&container_name("../x").replace("mito-", "")));
    }

    #[tokio::test]
    async fn run_refuses_a_bad_id_without_touching_disk() {
        let dir = std::env::temp_dir().join(format!("mito-badid-{}", uuid::Uuid::new_v4()));
        let (out, _rx) = mpsc::unbounded_channel();
        let (_tx, procs) = watch::channel(Arc::new(ProcSnapshot::default()));
        let ctx = ExecCtx { data_dir: dir.clone(), out, procs, agents: HashMap::new(), allow_path_workspaces: false, linux_box: None, cell: None, source: None };
        let (_c, ctl) = mpsc::unbounded_channel();
        let o = run("../x".into(), 1, JobSpec::shell("true"), ctx, ctl).await;
        assert!(matches!(o.reason, ExitReason::SpawnFailed { ref message } if message.contains("invalid job id")));
        assert!(!dir.exists());
    }

    #[test]
    fn worker_variables_are_removed_but_job_ones_can_be_set_after() {
        let mut c = tokio::process::Command::new("x");
        scrub_worker_env(&mut c);
        c.env("MITO_TOKEN", "job-own").env("MITO_JOB_ID", "j");
        let envs: HashMap<String, Option<String>> =
            c.as_std().get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
        for k in WORKER_ENV.iter().filter(|k| **k != "MITO_TOKEN") {
            assert_eq!(envs[*k], None, "{k} must be removed");
        }
        assert_eq!(envs["MITO_TOKEN"].as_deref(), Some("job-own"));
        assert_eq!(envs["MITO_JOB_ID"].as_deref(), Some("j"));
    }

    #[test]
    fn git_arguments_cannot_be_read_as_options() {
        let (clone, checkout) = git_args("https://h/r.git", Some("v1")).unwrap();
        assert_eq!(clone, ["clone", "--quiet", "--", "https://h/r.git", "."]);
        assert_eq!(checkout.unwrap(), ["checkout", "--quiet", "v1", "--"]);
        let (clone, checkout) = git_args("https://h/r.git", None).unwrap();
        assert_eq!(clone, ["clone", "--quiet", "--depth", "1", "--", "https://h/r.git", "."]);
        assert!(checkout.is_none());
        for url in ["--upload-pack=evil", "-x", "", "a\nb"] {
            assert!(git_args(url, None).is_err(), "{url:?}");
        }
        for rev in ["--orphan", "-b", "", "x\0y"] {
            assert!(git_args("https://h/r", Some(rev)).is_err(), "{rev:?}");
        }
    }

    #[test]
    fn utf8_split_keeps_partial_sequences() {
        let s = "héllo".as_bytes();
        let (text, rest) = split_utf8(&s[..2]); // 'h' + first byte of 'é'
        assert_eq!(text, "h");
        assert_eq!(rest, vec![s[1]]);
        let (text, rest) = split_utf8(s);
        assert_eq!(text, "héllo");
        assert!(rest.is_empty());
    }

    #[test]
    fn docker_command_mounts_workspace_and_limits() {
        let mut spec = JobSpec::shell("make test");
        spec.backend = BackendKind::Docker;
        spec.image = Some("rust:1".into());
        spec.limits.max_mem_mb = Some(1024);
        spec.env.insert("A".into(), "1".into());
        let a = docker_args("abc", &spec, Path::new("/w/abc"));
        let joined = a.join(" ");
        assert!(joined.starts_with("run --rm --name mito-abc -v /w/abc:/workspace -w /workspace --memory 1024m"));
        assert!(joined.ends_with("-e A=1 rust:1 sh -c make test"));
    }

    #[test]
    fn docker_mounts_refuse_extra_colons() {
        assert!(docker_mountable("/home/me/proj"));
        assert!(docker_mountable(r"C:\Users\me\proj"));
        assert!(!docker_mountable("/tmp/x:/etc:ro"));
        assert!(!docker_mountable(r"C:\x:/root"));
        assert!(!docker_mountable("x:y:z"));
    }
}
