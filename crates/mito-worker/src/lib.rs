//! Mitochondria worker: makes one device (laptop, desktop, phone) part of the network.
//!
//! It registers the device, streams telemetry, runs the jobs the coordinator
//! places on it in isolated workspaces, enforces their limits, and keeps
//! going through network drops: jobs keep running while the coordinator is
//! unreachable, their output and results wait in an outbox, and the worker
//! reconnects with backoff and re-attaches them.

pub mod cgroup;
pub mod signin;
pub mod cell;
pub mod changes;
pub mod clean;
pub mod copies;
pub mod exec;
pub mod linuxbox;
pub mod net;
pub mod platform;
pub mod pty;
pub mod settings_file;
pub mod stress;
pub mod telemetry;
pub mod toolchains;
pub mod workspaces;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use serde::{Deserialize, Serialize};
use mito_proto::{
    AgentInfo, BackendKind, CoordMsg, DeviceInfo, JobId, JobMem, PROTOCOL_VERSION, Resources, Share, WorkerMsg, WorkspaceSpec, agents,
};

use crate::exec::{ExecCtx, JobCtl, Stop};
use crate::telemetry::{Policy, ProcSnapshot, Probe, Simulation};

#[derive(Clone, Debug)]
pub struct WorkerConfig {
    /// `host:port` or a ws/http URL; `None` discovers one on the LAN.
    pub coordinator: Option<String>,
    pub token: Option<String>,
    /// One-time pairing code, traded for a token that is then saved.
    pub pair_code: Option<String>,
    /// Pair, save the token, and exit without serving.
    pub pair_only: bool,
    pub name: Option<String>,
    pub device_id: Option<String>,
    pub data_dir: PathBuf,
    pub max_jobs: u32,
    pub reserve_mb: Option<u64>,
    pub tags: Vec<String>,
    /// Tell the network which common toolchains are installed (names and
    /// version numbers only). Off with `--no-toolchains`.
    pub toolchains: bool,
    pub sim: Simulation,
    pub policy: Policy,
    pub allow_path_workspaces: bool,
    /// Extra or overriding agent CLIs: kind -> executable.
    pub agents: Vec<(String, PathBuf)>,
    /// Tell the network which agents aren't signed in (so jobs skip them).
    /// Off for stand-in agents, which have no login to find.
    pub check_sign_in: bool,
    /// The `mito` command agents get as their tools. None: the one next to
    /// this program, else on PATH.
    pub mito: Option<PathBuf>,
    pub docker: bool,
    /// The Linux box (phones): offered as the `linuxbox` backend once installed.
    pub linux_box: Option<linuxbox::BoxConfig>,
    /// What the owner lets Mitochondria use on this device.
    pub sharing: Sharing,
    /// How long a finished job's workspace is kept before it is removed.
    pub keep_workspaces: Duration,
    /// Let other devices change the sharing limits (`SetShare`).
    pub remote_share: bool,
    /// This device can keep a copy of the coordinator and take over (the
    /// desktop app's runtime watches [`WorkerHandle::standby`]).
    pub can_standby: bool,
    /// The sharing limits above came from the command line or the app, so a
    /// limit saved from an earlier remote change must not override them.
    pub sharing_pinned: bool,
}

/// The owner's sharing settings (the sliders in the desktop and phone apps).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sharing {
    /// Most memory Mitochondria's jobs may use together. None: everything above the
    /// device's reserve.
    #[serde(default)]
    pub mem_mb: Option<u64>,
    /// Most CPU cores Mitochondria's jobs may reserve.
    #[serde(default)]
    pub cpus: Option<f32>,
    /// Most disk Mitochondria's workspaces may take up.
    #[serde(default)]
    pub disk_mb: Option<u64>,
    /// Take no new work (running jobs finish).
    #[serde(default)]
    pub paused: bool,
}

/// Settings that can change while the worker runs.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub sharing: Option<Sharing>,
    /// Only the memory limit, leaving the other limits as they are; 0 is no limit.
    pub share_mem_mb: Option<u64>,
    pub policy: Option<Policy>,
    pub max_jobs: Option<u32>,
    /// Let other devices change the sharing limits.
    pub remote_share: Option<bool>,
}

/// What the worker is doing, for apps that embed it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Status {
    /// starting, discovering, pairing, connecting, connected, offline, stopped, failed
    pub state: String,
    pub coordinator: Option<String>,
    pub device_id: Option<String>,
    pub name: Option<String>,
    pub running_jobs: usize,
    pub jobs_mem_mb: u64,
    pub disk_used_mb: u64,
    pub error: Option<String>,
    /// This device is the standby: the token it pulls copies of the
    /// coordinator's database with. Never serialized or printed.
    #[serde(skip)]
    pub standby: Option<StandbyGrant>,
}

/// The standby's token, kept out of logs and the app's window.
#[derive(Clone, PartialEq, Eq)]
pub struct StandbyGrant(pub String);

impl std::fmt::Debug for StandbyGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StandbyGrant(hidden)")
    }
}

impl WorkerConfig {
    pub fn new(data_dir: PathBuf) -> WorkerConfig {
        WorkerConfig {
            coordinator: None,
            token: None,
            pair_code: None,
            pair_only: false,
            name: None,
            device_id: None,
            data_dir,
            max_jobs: 4,
            reserve_mb: None,
            tags: vec![],
            sim: Simulation::default(),
            policy: Policy { min_battery: 20.0, only_when_charging: false },
            allow_path_workspaces: false,
            agents: vec![],
            check_sign_in: true,
            mito: None,
            docker: true,
            linux_box: None,
            sharing: Sharing::default(),
            keep_workspaces: Duration::from_secs(24 * 3600),
            remote_share: true,
            can_standby: false,
            sharing_pinned: false,
            toolchains: true,
        }
    }
}

/// Control a running worker (embedding apps, tests, the CLI's demos).
#[derive(Debug)]
pub enum Control {
    /// Drop the connection and stay offline for a while; jobs keep running.
    Disconnect(Duration),
    /// Change sharing, battery policy or job slots without restarting.
    Reconfigure(Settings),
    /// Stop every job and exit.
    Shutdown,
}

pub struct WorkerHandle {
    pub ctl: mpsc::UnboundedSender<Control>,
    pub status: watch::Receiver<Status>,
    pub task: tokio::task::JoinHandle<Result<()>>,
}

pub fn spawn(cfg: WorkerConfig) -> WorkerHandle {
    let (ctl, rx) = mpsc::unbounded_channel();
    let (status_tx, status) = watch::channel(Status { state: "starting".into(), ..Default::default() });
    WorkerHandle { ctl, status, task: tokio::spawn(run_with_status(cfg, rx, status_tx)) }
}

struct Slot {
    ctl: mpsc::UnboundedSender<JobCtl>,
    /// A stop has been sent; it is on its way out.
    stopping: bool,
    paused: bool,
    pid: Option<u32>,
    reserved_mb: u64,
    /// Runs inside the Linux box.
    in_box: bool,
    /// Running when the share was lowered below what it uses: it may finish.
    /// Lowering a limit only keeps new work away; it never kills a job.
    grandfathered: bool,
}

impl Slot {
    fn stop(&mut self, why: Stop) {
        if !self.stopping {
            self.stopping = true;
            let _ = self.ctl.send(JobCtl::Stop(why));
        }
    }
}

/// Everything waiting to reach the coordinator.
struct Outbox {
    q: VecDeque<WorkerMsg>,
    output_bytes: usize,
}

const OUTBOX_OUTPUT_CAP: usize = 8 << 20;

impl Outbox {
    fn push(&mut self, m: WorkerMsg) {
        if let WorkerMsg::JobOutput { chunk, .. } = &m {
            self.output_bytes += chunk.data.len();
            // Over the cap, drop the oldest output; never results.
            while self.output_bytes > OUTBOX_OUTPUT_CAP {
                let Some(i) = self.q.iter().position(|m| matches!(m, WorkerMsg::JobOutput { .. })) else { break };
                if let Some(WorkerMsg::JobOutput { chunk, .. }) = self.q.remove(i) {
                    self.output_bytes -= chunk.data.len();
                }
            }
        }
        self.q.push_back(m);
    }

    fn pop(&mut self) -> Option<WorkerMsg> {
        let m = self.q.pop_front()?;
        if let WorkerMsg::JobOutput { chunk, .. } = &m {
            self.output_bytes -= chunk.data.len();
        }
        Some(m)
    }
}

struct Worker {
    cfg: WorkerConfig,
    info: DeviceInfo,
    token: String,
    probe: Probe,
    procs: watch::Receiver<Arc<ProcSnapshot>>,
    jobs: HashMap<JobId, Slot>,
    outbox: Outbox,
    out_tx: mpsc::UnboundedSender<WorkerMsg>,
    out_rx: mpsc::UnboundedReceiver<WorkerMsg>,
    agent_paths: HashMap<String, PathBuf>,
    heartbeat: Duration,
    shutting_down: bool,
    status: watch::Sender<Status>,
    disk_used_mb: Arc<AtomicU64>,
    sweeping: Arc<AtomicBool>,
    last_sweep: Option<Instant>,
    /// The coordinator this worker talks to, as `host:port`: what an agent
    /// job's own `mito` connects to.
    coordinator: Option<String>,
    /// The `mito` command on this device, found once.
    mito: Option<PathBuf>,
    /// Where else the coordinator can be reached (the standby, once it has
    /// taken over), as the coordinator last said. Saved in `fallbacks`.
    fallbacks: Vec<String>,
    /// Installed agents that aren't signed in, and when that was last checked.
    signed_out: (Vec<String>, Option<Instant>),
    /// The agents on the device itself (the box's are added to `info.agents`).
    host_agents: Vec<AgentInfo>,
    /// When the Linux box was last looked at for newly installed agents.
    box_checked: Option<Instant>,
}

/// The device's agents: its own, then those only in its Linux box, with
/// their path inside the box (terminals that run them open there), sorted.
fn with_box_agents(host: &[AgentInfo], boxed: &[(String, String)]) -> Vec<AgentInfo> {
    let mut all = host.to_vec();
    for (kind, path) in boxed {
        if !host.iter().any(|a| a.kind == *kind) {
            all.push(AgentInfo { kind: kind.clone(), path: path.clone() });
        }
    }
    all.sort_by(|a, b| a.kind.cmp(&b.kind));
    all
}

/// The kinds that are only in the box.
fn box_only(host: &[AgentInfo], boxed: &[(String, String)]) -> Vec<String> {
    boxed.iter().filter(|(k, _)| !host.iter().any(|a| a.kind == *k)).map(|(k, _)| k.clone()).collect()
}

const FALLBACKS_FILE: &str = "fallbacks";

/// The fallback addresses saved in `data_dir`, one per line.
pub fn load_fallbacks(data_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(data_dir.join(FALLBACKS_FILE))
        .map(|s| s.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The addresses to try, in order: the main one, then the fallbacks.
fn addresses(main: &str, fallbacks: &[String]) -> Vec<String> {
    let mut v = vec![main.to_string()];
    for f in fallbacks {
        if !v.iter().any(|a| net::base_addr(a) == net::base_addr(f)) {
            v.push(f.clone());
        }
    }
    v
}

/// Which of `len` addresses to try after address `at`: after a session
/// (`connected`), the main one again; after a failure, the next one. Also
/// whether every address has now failed in a row (time to back off).
fn next_address(at: usize, len: usize, connected: bool) -> (usize, bool) {
    if connected || len <= 1 {
        return (0, !connected);
    }
    let next = (at + 1) % len;
    (next, next == 0)
}

enum SessionEnd {
    Lost,
    Offline(Duration),
    Shutdown,
}

pub async fn run(cfg: WorkerConfig, ctl: mpsc::UnboundedReceiver<Control>) -> Result<()> {
    let (status, _) = watch::channel(Status::default());
    run_with_status(cfg, ctl, status).await
}

pub async fn run_with_status(
    cfg: WorkerConfig,
    ctl: mpsc::UnboundedReceiver<Control>,
    status: watch::Sender<Status>,
) -> Result<()> {
    let result = run_inner(cfg, ctl, &status).await;
    status.send_modify(|s| {
        s.state = if result.is_ok() { "stopped".into() } else { "failed".into() };
        s.error = result.as_ref().err().map(|e| format!("{e:#}"));
    });
    result
}

async fn run_inner(mut cfg: WorkerConfig, mut ctl: mpsc::UnboundedReceiver<Control>, status: &watch::Sender<Status>) -> Result<()> {
    std::fs::create_dir_all(&cfg.data_dir).with_context(|| format!("cannot create {}", cfg.data_dir.display()))?;
    if let Ok(abs) = std::path::absolute(&cfg.data_dir) {
        cfg.data_dir = abs;
    }
    let device_id = match cfg.device_id.clone() {
        Some(id) => id,
        None => load_or_create(&cfg.data_dir.join("device-id"), mito_proto::new_id)?,
    };

    status.send_modify(|s| {
        s.device_id = Some(device_id.clone());
        s.name = Some(cfg.name.clone().unwrap_or_else(hostname));
    });

    let token_file = cfg.data_dir.join("token");
    let pin_file = cfg.data_dir.join("coordinator");
    if cfg.coordinator.is_none() {
        let saved = std::fs::read_to_string(&pin_file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let has_token = cfg.token.is_some() || token_file.exists();
        match resolve_coordinator(None, saved, has_token, cfg.pair_code.is_some()) {
            Resolution::Use(addr) => {
                info!(%addr, "using the saved coordinator");
                cfg.coordinator = Some(addr);
            }
            Resolution::Discover => {
                info!("looking for a coordinator on the LAN to pair with…");
                status.send_modify(|s| s.state = "discovering".into());
                loop {
                    if let Some(addr) = net::discover(Duration::from_secs(5)).await? {
                        info!(%addr, "found a coordinator");
                        cfg.coordinator = Some(addr);
                        break;
                    }
                    if let Ok(Control::Shutdown) = ctl.try_recv() {
                        return Ok(());
                    }
                }
            }
            Resolution::Refuse(msg) => bail!("{msg}"),
        }
    }
    let addr = cfg.coordinator.clone().unwrap();
    status.send_modify(|s| s.coordinator = Some(addr.clone()));

    if cfg.pair_only && cfg.pair_code.is_none() {
        bail!("--pair-only needs --pair <code>");
    }
    let token = match (&cfg.token, &cfg.pair_code) {
        (Some(t), _) => t.clone(),
        (None, Some(code)) => {
            status.send_modify(|s| s.state = "pairing".into());
            let name = cfg.name.clone().unwrap_or_else(hostname);
            let t = net::pair(&addr, code, &name).await?;
            write_private(&token_file, &t)?;
            save_pin(&pin_file, &addr)?;
            info!("paired with the coordinator; token saved");
            if cfg.pair_only {
                println!("Paired with {addr}. Token saved in {}.", token_file.display());
                return Ok(());
            }
            t
        }
        (None, None) => std::fs::read_to_string(&token_file)
            .map(|t| t.trim().to_string())
            .context("no token: pass --token, or --pair <code> from the coordinator")?,
    };

    let mut probe = Probe::new(&cfg.data_dir, cfg.sim.clone());
    let platform = probe.platform();
    let first = probe.resources(0, &cfg.policy);
    let mut agent_paths: HashMap<String, PathBuf> = HashMap::new();
    for def in agents::KNOWN {
        if let Some(p) = def.binaries.iter().find_map(|b| platform::which(b)) {
            agent_paths.insert(def.kind.to_string(), p);
        }
    }
    for (kind, path) in &cfg.agents {
        agent_paths.insert(kind.to_ascii_lowercase(), path.clone());
    }
    let mut backends = vec![BackendKind::Process];
    if cfg.docker && platform::which("docker").is_some() {
        backends.push(BackendKind::Docker);
    }
    if cfg.linux_box.as_ref().is_some_and(|b| b.is_installed()) {
        backends.push(BackendKind::LinuxBox);
    }
    let mut host_agents: Vec<AgentInfo> =
        agent_paths.iter().map(|(k, p)| AgentInfo { kind: k.clone(), path: p.display().to_string() }).collect();
    host_agents.sort_by(|a, b| a.kind.cmp(&b.kind));
    let boxed = cfg.linux_box.as_ref().filter(|b| b.is_installed()).map(|b| b.agents()).unwrap_or_default();
    let agent_list = with_box_agents(&host_agents, &boxed);

    let info = DeviceInfo {
        device_id,
        name: cfg.name.clone().unwrap_or_else(hostname),
        platform,
        os_version: System::os_version(),
        arch: std::env::consts::ARCH.to_string(),
        hostname: hostname(),
        backends,
        agents: agent_list,
        tags: cfg.tags.clone(),
        max_concurrent_jobs: cfg.max_jobs.max(1),
        reserve_mb: cfg.reserve_mb.unwrap_or_else(|| match cgroup::current() {
            // Sized by its cgroup (a container): no OS or desktop in there to protect.
            Some(l) if l.limit_mb <= first.mem_total_mb => cgroup::container_reserve_mb(first.mem_total_mb),
            _ => platform::default_reserve_mb(platform, first.mem_total_mb),
        }),
        worker_version: env!("CARGO_PKG_VERSION").into(),
        remote_share: cfg.remote_share,
        can_standby: cfg.can_standby,
        // A simulated device shares this machine's tools; leave them out.
        toolchains: if cfg.toolchains && cfg.sim.mem_mb.is_none() { toolchains::detect() } else { Vec::new() },
        workspaces: true,
    };
    info!(
        name = %info.name, id = %info.device_id, platform = platform.as_str(),
        mem_mb = first.mem_total_mb, reserve_mb = info.reserve_mb, agents = ?agent_paths.keys().collect::<Vec<_>>(),
        "worker starting"
    );

    // One process-table refresh per second, shared by every job's limit checks.
    let (procs_tx, procs) = watch::channel(Arc::new(ProcSnapshot::default()));
    let monitor_sim = cfg.sim.clone();
    let monitor_dir = cfg.data_dir.clone();
    let monitor = tokio::task::spawn_blocking(move || {
        let mut p = Probe::new(&monitor_dir, monitor_sim);
        loop {
            if procs_tx.send(Arc::new(p.processes())).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });

    if !cfg.sharing_pinned
        && let Some(saved) = load_share(&cfg.data_dir)
    {
        info!(?saved, "using the sharing limits saved from last time");
        cfg.sharing = Sharing { paused: cfg.sharing.paused, ..saved };
    }
    platform::acquire_wake_lock();
    platform::set_total_memory_cap(cfg.sharing.mem_mb.map(platform::kernel_cap_mb));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let fallbacks = load_fallbacks(&cfg.data_dir);
    let mito = cfg.mito.clone().or_else(cell::find_mito);
    let mut w = Worker {
        cfg,
        info,
        token,
        probe,
        procs,
        jobs: HashMap::new(),
        outbox: Outbox { q: VecDeque::new(), output_bytes: 0 },
        out_tx,
        out_rx,
        agent_paths,
        heartbeat: Duration::from_secs(2),
        shutting_down: false,
        status: status.clone(),
        disk_used_mb: Arc::new(AtomicU64::new(0)),
        sweeping: Arc::new(AtomicBool::new(false)),
        last_sweep: None,
        signed_out: (Vec::new(), None),
        host_agents,
        box_checked: None,
        coordinator: None,
        mito,
        fallbacks,
    };
    platform::notify_status(0);
    w.housekeeping();

    let result = w.connect_loop(&addr, &mut ctl).await;
    platform::release_wake_lock();
    drop(w);
    monitor.abort();
    result
}

impl Worker {
    async fn connect_loop(&mut self, addr: &str, ctl: &mut mpsc::UnboundedReceiver<Control>) -> Result<()> {
        let mut backoff = Duration::from_millis(500);
        let mut at = 0;
        loop {
            if self.shutting_down && self.jobs.is_empty() {
                return Ok(());
            }
            // The main address first, then where the standby serves if it took over.
            let addrs = addresses(addr, &self.fallbacks);
            let here = addrs[at.min(addrs.len() - 1)].clone();
            let url = net::worker_url(&here);
            self.coordinator = Some(net::base_addr(&here));
            self.status.send_if_modified(|s| {
                let changed = s.coordinator.as_deref() != Some(here.as_str());
                s.coordinator = Some(here.clone());
                changed
            });
            self.set_state("connecting");
            let (end, connected) = match tokio_tungstenite::connect_async(url.as_str()).await {
                Ok((ws, _)) => {
                    backoff = Duration::from_millis(500);
                    if at > 0 {
                        info!(%here, "the main coordinator is away; connected to the standby");
                    }
                    (self.session(ws, ctl).await?, true)
                }
                Err(e) => {
                    warn!(error = %e, %url, "cannot reach the coordinator");
                    (SessionEnd::Lost, false)
                }
            };
            let (next, whole_round_failed) = next_address(at, addrs.len(), connected);
            at = next;
            if matches!(end, SessionEnd::Lost) && !connected && !whole_round_failed {
                // Try the next address straight away.
                continue;
            }
            let pause = match end {
                SessionEnd::Shutdown => {
                    self.stop_all();
                    // Give jobs a moment to report, best effort.
                    self.offline(Duration::from_secs(2), ctl).await;
                    return Ok(());
                }
                SessionEnd::Offline(d) if d.is_zero() => continue,
                SessionEnd::Offline(d) => d,
                SessionEnd::Lost => {
                    let jitter = Duration::from_millis(mito_proto::now_ms() as u64 % 250);
                    let d = backoff + jitter;
                    backoff = (backoff * 2).min(Duration::from_secs(15));
                    d
                }
            };
            self.set_state("offline");
            if self.offline(pause, ctl).await {
                self.stop_all();
                self.offline(Duration::from_secs(2), ctl).await;
                return Ok(());
            }
        }
    }

    /// Wait while disconnected, keeping job messages in the outbox.
    /// Returns true if asked to shut down.
    async fn offline(&mut self, d: Duration, ctl: &mut mpsc::UnboundedReceiver<Control>) -> bool {
        let sleep = tokio::time::sleep(d);
        tokio::pin!(sleep);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = &mut sleep => return false,
                _ = tick.tick() => self.housekeeping(),
                Some(m) = self.out_rx.recv() => {
                    if let Some(id) = exited_id(&m) && let Some(s) = self.jobs.get_mut(&id) {
                        // Keep the slot (the coordinator must hear the result)
                        // but it no longer holds memory.
                        s.pid = None;
                    }
                    self.track(m)
                }
                c = ctl.recv() => match c {
                    Some(Control::Shutdown) => { self.shutting_down = true; return true; }
                    Some(Control::Reconfigure(s)) => { self.reconfigure(s); }
                    Some(Control::Disconnect(_)) => {}
                    None => {}
                },
            }
        }
    }

    /// Look in the Linux box every few seconds; true (and `info` updated) when
    /// an agent was installed or removed there.
    fn box_agents_changed(&mut self) -> bool {
        if self.box_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return false;
        }
        self.box_checked = Some(Instant::now());
        let Some(b) = self.cfg.linux_box.as_ref() else { return false };
        let boxed = if b.is_installed() { b.agents() } else { Vec::new() };
        let all = with_box_agents(&self.host_agents, &boxed);
        if all == self.info.agents {
            return false;
        }
        self.info.agents = all;
        self.signed_out.1 = None;
        true
    }

    fn set_state(&self, state: &str) {
        self.status.send_if_modified(|s| {
            let changed = s.state != state;
            s.state = state.to_string();
            changed
        });
    }

    /// Apply new settings. Returns true if the coordinator must hear a new
    /// device description (a reconnect, which running jobs survive).
    fn reconfigure(&mut self, s: Settings) -> bool {
        let mut reconnect = false;
        let sharing = match (s.sharing, s.share_mem_mb) {
            (Some(all), _) => Some(all),
            (None, Some(mb)) => Some(Sharing { mem_mb: Some(mb).filter(|m| *m > 0), ..self.cfg.sharing.clone() }),
            (None, None) => None,
        };
        if let Some(sharing) = sharing {
            if sharing.mem_mb != self.cfg.sharing.mem_mb {
                platform::set_total_memory_cap(sharing.mem_mb.map(platform::kernel_cap_mb));
            }
            info!(?sharing, "sharing settings changed");
            let lowered = match (self.cfg.sharing.mem_mb, sharing.mem_mb) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(old), Some(new)) => new < old,
            };
            if lowered {
                for s in self.jobs.values_mut() {
                    s.grandfathered = true;
                }
            }
            if let Err(e) = save_share(&self.cfg.data_dir, &sharing) {
                warn!(error = %e, "could not save the sharing limits");
            }
            self.cfg.sharing = sharing;
            self.last_sweep = None;
        }
        if let Some(p) = s.policy {
            self.cfg.policy = p;
        }
        if let Some(allow) = s.remote_share
            && allow != self.cfg.remote_share
        {
            self.cfg.remote_share = allow;
            self.info.remote_share = allow;
            reconnect = true;
        }
        if let Some(n) = s.max_jobs.map(|n| n.max(1))
            && n != self.info.max_concurrent_jobs
        {
            self.cfg.max_jobs = n;
            self.info.max_concurrent_jobs = n;
            reconnect = true;
        }
        reconnect
    }

    /// The device's resources as the coordinator should see them: hardware
    /// telemetry plus the owner's sharing limits.
    fn resources(&mut self) -> Resources {
        let jobs_mem = self.jobs_mem_mb();
        let mut r = self.probe.resources(jobs_mem, &self.cfg.policy);
        r.mito_mem_mb = self.procs.borrow().process_mem_mb(std::process::id());
        // A sign-in shows up within a few seconds; the check is a few file lookups.
        if !self.cfg.check_sign_in {
            self.signed_out = (Vec::new(), Some(Instant::now()));
        } else if self.signed_out.1.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            let installed: Vec<String> = self.host_agents.iter().map(|a| a.kind.clone()).collect();
            let mut out = signin::signed_out(&installed);
            if let Some(b) = self.cfg.linux_box.as_ref().filter(|b| b.is_installed()) {
                out.extend(b.signed_out(&box_only(&self.host_agents, &b.agents())));
            }
            self.signed_out = (out, Some(Instant::now()));
        }
        r.signed_out = self.signed_out.0.clone();
        let s = &self.cfg.sharing;
        r.share = Share { mem_mb: s.mem_mb, cpus: s.cpus, disk_mb: s.disk_mb, disk_used_mb: self.disk_used_mb.load(Ordering::Relaxed) };
        if s.paused && r.accepting {
            r.accepting = false;
            r.not_accepting_reason = Some("sharing is paused".into());
        }
        self.status.send_modify(|st| {
            st.running_jobs = self.jobs.len();
            st.jobs_mem_mb = jobs_mem;
            st.disk_used_mb = r.share.disk_used_mb;
        });
        r
    }

    /// Periodic upkeep, connected or not: keep jobs within the shared memory
    /// and workspaces within the shared disk.
    fn housekeeping(&mut self) {
        self.publish_running();
        self.enforce_memory_share();
        let due = self.last_sweep.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
        if due && !self.sweeping.swap(true, Ordering::AcqRel) {
            self.last_sweep = Some(Instant::now());
            let root = self.cfg.data_dir.join("workspaces");
            let snapshots = changes::snapshots_dir(&self.cfg.data_dir);
            let data = self.cfg.data_dir.clone();
            let running: HashSet<String> = self.jobs.keys().cloned().collect();
            let (budget, keep) = (self.cfg.sharing.disk_mb, self.cfg.keep_workspaces);
            let (used, busy) = (self.disk_used_mb.clone(), self.sweeping.clone());
            tokio::task::spawn_blocking(move || {
                // Records of jobs that never finished here (the worker stopped mid-job).
                workspaces::sweep(&snapshots, &running, None, keep);
                copies::sweep(&data);
                let s = workspaces::sweep(&root, &running, budget, keep);
                if s.removed > 0 {
                    info!(removed = s.removed, freed_mb = s.freed_mb, used_mb = s.used_mb, "cleaned up old workspaces");
                }
                used.store(s.used_mb, Ordering::Relaxed);
                busy.store(false, Ordering::Release);
            });
        }
    }

    /// Tell `mito-worker clean`, run from outside, which jobs are in use.
    fn publish_running(&self) {
        let ids: Vec<String> = self.jobs.keys().cloned().collect();
        clean::write_running(&self.cfg.data_dir, &ids, self.jobs.values().any(|s| s.in_box));
    }

    /// Measure or clear caches off the session loop; the answer goes out
    /// through the normal outbox.
    fn start_clean(&self, request_id: String, kinds: Vec<mito_proto::CleanKind>, dry_run: bool) {
        let data_dir = self.cfg.data_dir.clone();
        let box_root = self.cfg.linux_box.as_ref().filter(|b| b.is_installed()).map(|b| b.rootfs());
        let running: HashSet<String> = self.jobs.keys().cloned().collect();
        let busy = self.jobs.values().any(|s| s.in_box);
        let out = self.out_tx.clone();
        tokio::task::spawn_blocking(move || {
            let report = clean::clean(&data_dir, box_root.as_deref(), &running, busy, &kinds, dry_run);
            // What is left after a real cleaning; what there was for a dry run.
            let items = clean::measure(&data_dir, box_root.as_deref(), &running, busy);
            info!(freed_mb = report.freed_mb, dry_run, "cleaned caches on request");
            let _ = out.send(WorkerMsg::CleanReport { request_id, items, report });
        });
    }

    /// If Mitochondria's jobs together use more memory than the device shares, stop
    /// the one furthest over its own reservation.
    fn enforce_memory_share(&mut self) {
        let Some(share) = self.cfg.sharing.mem_mb else { return };
        let snap = self.procs.borrow().clone();
        let usage: Vec<(JobId, u64, u64, bool)> = self
            .jobs
            .iter()
            .filter(|(_, s)| !s.stopping)
            .filter_map(|(id, s)| s.pid.map(|pid| (id.clone(), snap.tree_mem_mb(pid), s.reserved_mb, s.grandfathered)))
            .collect();
        let total: u64 = usage.iter().map(|u| u.1).sum();
        if total <= share {
            // Back within the limit: jobs that stayed through a lowering are held to it again.
            for s in self.jobs.values_mut() {
                s.grandfathered = false;
            }
            return;
        }
        let usage: Vec<(JobId, u64, u64)> = usage.into_iter().filter(|u| !u.3).map(|u| (u.0, u.1, u.2)).collect();
        let Some((victim, used, reserved)) =
            usage.into_iter().max_by_key(|(_, used, reserved)| (used.saturating_sub(*reserved), *used))
        else {
            return;
        };
        warn!(job = %victim, used, reserved, total, share, "jobs are over the shared memory; stopping one");
        if let Some(s) = self.jobs.get_mut(&victim) {
            s.stop(Stop::OverShare { used_mb: total, share_mb: share });
        }
    }

    /// Note job-level facts from executor messages, then queue them.
    fn track(&mut self, m: WorkerMsg) {
        self.note(&m);
        self.outbox.push(m);
    }

    /// Facts about jobs carried by executor messages.
    fn note(&mut self, m: &WorkerMsg) {
        match m {
            WorkerMsg::JobStarted { job_id, pid } => {
                if let Some(s) = self.jobs.get_mut(job_id) {
                    s.pid = *pid;
                }
            }
            WorkerMsg::JobPaused { job_id, paused } => {
                if let Some(s) = self.jobs.get_mut(job_id) {
                    s.paused = *paused;
                }
            }
            _ => {}
        }
    }

    fn stop_all(&mut self) {
        for slot in self.jobs.values_mut() {
            slot.stop(Stop::Cancel);
        }
    }

    /// Each running job's memory (by member pids), for telemetry.
    fn jobs_mem(&self) -> Vec<JobMem> {
        let snap = self.procs.borrow();
        self.jobs
            .iter()
            .filter_map(|(id, s)| s.pid.map(|pid| JobMem { job_id: id.clone(), mem_mb: snap.tree_mem_mb(pid) }))
            .collect()
    }

    fn jobs_mem_mb(&self) -> u64 {
        let snap = self.procs.borrow();
        self.jobs.values().filter_map(|s| s.pid).map(|pid| snap.tree_mem_mb(pid)).sum()
    }

    async fn session<S>(&mut self, ws: S, ctl: &mut mpsc::UnboundedReceiver<Control>) -> Result<SessionEnd>
    where
        S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
            + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
            + Unpin,
    {
        let (mut sink, mut stream) = ws.split();
        let resources = self.resources();
        let hello = WorkerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            token: self.token.clone(),
            device: self.info.clone(),
            resources,
            running_jobs: self.jobs.keys().cloned().collect(),
            paused_jobs: self.jobs.iter().filter(|(_, s)| s.paused).map(|(id, _)| id.clone()).collect(),
        };
        sink.send(text(&hello)).await?;

        match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => match serde_json::from_str::<CoordMsg>(&t) {
                Ok(CoordMsg::Welcome { heartbeat_ms, .. }) => {
                    self.heartbeat = Duration::from_millis(heartbeat_ms.clamp(250, 60_000));
                    if let Some(addr) = self.cfg.coordinator.clone()
                        && let Err(e) = save_pin(&self.cfg.data_dir.join("coordinator"), &addr)
                    {
                        warn!(error = %e, "could not save the coordinator address");
                    }
                }
                Ok(CoordMsg::Refused { reason }) => {
                    if reason.contains("token") || reason.contains("protocol") {
                        bail!("coordinator refused this worker: {reason}");
                    }
                    warn!(%reason, "coordinator refused the connection");
                    return Ok(SessionEnd::Lost);
                }
                _ => return Ok(SessionEnd::Lost),
            },
            _ => return Ok(SessionEnd::Lost),
        }
        info!(running = self.jobs.len(), queued = self.outbox.q.len(), "connected to the coordinator");
        self.set_state("connected");

        // Deliver what piled up while offline, in order. The Hello listed
        // jobs whose results are in here, so the coordinator still owns them.
        while let Some(m) = self.outbox.pop() {
            let exited = exited_id(&m);
            if sink.send(text(&m)).await.is_err() {
                self.outbox.q.push_front(m);
                return Ok(SessionEnd::Lost);
            }
            if let Some(id) = exited {
                self.jobs.remove(&id);
            }
        }
        platform::notify_status(self.jobs.len());

        let mut tick = tokio::time::interval(self.heartbeat);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    self.housekeeping();
                    if self.box_agents_changed() {
                        // The coordinator learns of new agents from a fresh hello.
                        info!(agents = ?self.info.agents.iter().map(|a| &a.kind).collect::<Vec<_>>(), "the Linux box's agents changed");
                        let _ = sink.close().await;
                        return Ok(SessionEnd::Offline(Duration::ZERO));
                    }
                    let resources = self.resources();
                    let m = self.telemetry(resources);
                    if sink.send(text(&m)).await.is_err() { return Ok(SessionEnd::Lost); }
                }
                Some(m) = self.out_rx.recv() => {
                    self.note(&m);
                    let exited = exited_id(&m);
                    if sink.send(text(&m)).await.is_err() {
                        self.outbox.push(m);
                        return Ok(SessionEnd::Lost);
                    }
                    if let Some(id) = exited {
                        self.jobs.remove(&id);
                        platform::notify_status(self.jobs.len());
                    }
                }
                msg = stream.next() => match msg {
                    Some(Ok(Message::Text(t))) => match serde_json::from_str::<CoordMsg>(&t) {
                        Ok(CoordMsg::Refused { reason }) => {
                            warn!(%reason, "coordinator closed this session");
                            return Ok(SessionEnd::Lost);
                        }
                        Ok(m) => {
                            if let Some(reply) = self.handle(m)
                                && sink.send(text(&reply)).await.is_err() { return Ok(SessionEnd::Lost); }
                        }
                        Err(e) => warn!(error = %e, "unparseable coordinator message"),
                    },
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        warn!("lost the coordinator connection");
                        return Ok(SessionEnd::Lost);
                    }
                    _ => {}
                },
                c = ctl.recv() => match c {
                    Some(Control::Disconnect(d)) => {
                        let _ = sink.close().await;
                        return Ok(SessionEnd::Offline(d));
                    }
                    Some(Control::Reconfigure(s)) => {
                        if self.reconfigure(s) {
                            let _ = sink.close().await;
                            return Ok(SessionEnd::Offline(Duration::ZERO));
                        }
                        // Let the coordinator see the new limits right away.
                        let resources = self.resources();
                        let m = self.telemetry(resources);
                        if sink.send(text(&m)).await.is_err() { return Ok(SessionEnd::Lost); }
                    }
                    Some(Control::Shutdown) => {
                        self.shutting_down = true;
                        return Ok(SessionEnd::Shutdown);
                    }
                    None => {}
                },
            }
        }
    }

    fn telemetry(&self, resources: Resources) -> WorkerMsg {
        WorkerMsg::Telemetry { resources, running_jobs: self.jobs.keys().cloned().collect(), jobs_mem: self.jobs_mem() }
    }

    fn handle(&mut self, m: CoordMsg) -> Option<WorkerMsg> {
        match m {
            CoordMsg::SetShare { share } => {
                if !self.cfg.remote_share {
                    warn!("ignored a sharing change from another device (not allowed here)");
                    return None;
                }
                let sharing = Sharing { mem_mb: share.mem_mb, cpus: share.cpus, disk_mb: share.disk_mb, paused: self.cfg.sharing.paused };
                self.reconfigure(Settings { sharing: Some(sharing), ..Default::default() });
                // Let the coordinator see the new limits right away.
                let resources = self.resources();
                Some(self.telemetry(resources))
            }
            CoordMsg::StartJob { job_id, attempt, spec, access } => {
                if let Some(reason) = self.refuse(&job_id, &spec) {
                    return Some(WorkerMsg::JobRejected { job_id, reason });
                }
                info!(job = %job_id, attempt, what = %spec.kind.summary(), "starting job");
                let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
                self.jobs.insert(
                    job_id.clone(),
                    Slot { ctl: ctl_tx, stopping: false, paused: false, pid: None, reserved_mb: spec.resources.mem_mb, in_box: spec.backend == BackendKind::LinuxBox, grandfathered: false },
                );
                self.publish_running();
                platform::notify_status(self.jobs.len());
                let ctx = ExecCtx {
                    data_dir: self.cfg.data_dir.clone(),
                    out: self.out_tx.clone(),
                    procs: self.procs.clone(),
                    agents: self.agent_paths.clone(),
                    allow_path_workspaces: self.cfg.allow_path_workspaces,
                    linux_box: self.cfg.linux_box.clone(),
                    source: self.coordinator.clone().map(|addr| copies::Source { addr, token: self.token.clone() }),
                    cell: access.zip(self.coordinator.clone()).map(|(token, addr)| cell::Cell {
                        // Inside the Linux box, 127.0.0.1 is still this device.
                        url: format!("http://{addr}"),
                        token,
                        job_id: job_id.clone(),
                        // A job started on its own heads a run of its own: what it splits off joins it.
                        run: Some(spec.group.clone().unwrap_or_else(|| format!("run-{job_id}"))),
                        parent: spec.parent.clone(),
                        device: self.info.name.clone(),
                        mito: self.mito.clone().filter(|_| spec.backend == BackendKind::Process),
                        fallbacks: self.fallbacks.clone(),
                    }),
                };
                let out = self.out_tx.clone();
                tokio::spawn(async move {
                    let outcome = exec::run(job_id.clone(), attempt, spec, ctx, ctl_rx).await;
                    info!(job = %job_id, reason = ?outcome.reason, code = ?outcome.exit_code, "job ended");
                    let _ = out.send(WorkerMsg::JobExited { job_id, outcome });
                });
                None
            }
            CoordMsg::CancelJob { job_id } | CoordMsg::DropJob { job_id } => {
                if let Some(s) = self.jobs.get_mut(&job_id).filter(|s| !s.stopping) {
                    info!(job = %job_id, "stopping job");
                    s.stop(Stop::Cancel);
                }
                None
            }
            CoordMsg::PauseJob { job_id } => {
                if let Some(s) = self.jobs.get(&job_id).filter(|s| !s.stopping) {
                    info!(job = %job_id, "pausing job");
                    let _ = s.ctl.send(JobCtl::Pause);
                }
                None
            }
            CoordMsg::ResumeJob { job_id } => {
                if let Some(s) = self.jobs.get(&job_id).filter(|s| !s.stopping) {
                    info!(job = %job_id, "resuming job");
                    let _ = s.ctl.send(JobCtl::Resume);
                }
                None
            }
            CoordMsg::Clean { request_id, kinds, dry_run } => {
                self.start_clean(request_id, kinds, dry_run);
                None
            }
            CoordMsg::JobInput { job_id, data } => {
                if let Some(s) = self.jobs.get(&job_id).filter(|s| !s.stopping) {
                    let _ = s.ctl.send(JobCtl::Input(data));
                }
                None
            }
            CoordMsg::JobResize { job_id, cols, rows } => {
                if let Some(s) = self.jobs.get(&job_id).filter(|s| !s.stopping) {
                    let _ = s.ctl.send(JobCtl::Resize { cols, rows });
                }
                None
            }
            CoordMsg::Standby { token } => {
                if self.cfg.can_standby {
                    info!(standby = token.is_some(), "the coordinator changed this device's standby role");
                    self.status.send_modify(|s| s.standby = token.map(StandbyGrant));
                }
                None
            }
            CoordMsg::Fallbacks { addrs } => {
                if addrs != self.fallbacks {
                    info!(?addrs, "the coordinator can also be reached at these addresses");
                    if let Err(e) = std::fs::write(self.cfg.data_dir.join(FALLBACKS_FILE), addrs.join("\n")) {
                        warn!(error = %e, "could not save the fallback addresses");
                    }
                    self.fallbacks = addrs;
                }
                None
            }
            CoordMsg::Welcome { .. } | CoordMsg::Refused { .. } => None,
        }
    }

    fn refuse(&self, job_id: &str, spec: &mito_proto::JobSpec) -> Option<String> {
        if !exec::valid_job_id(job_id) {
            return Some("invalid job id".into());
        }
        if self.jobs.contains_key(job_id) {
            return Some("already running here".into());
        }
        if self.jobs.len() as u32 >= self.info.max_concurrent_jobs {
            return Some("at its job limit".into());
        }
        if self.cfg.sharing.paused {
            return Some("sharing is paused".into());
        }
        if !self.info.backends.contains(&spec.backend) {
            return Some(format!("no {:?} backend", spec.backend).to_lowercase());
        }
        if let WorkspaceSpec::Path { path } = &spec.workspace {
            if !self.cfg.allow_path_workspaces {
                return Some("existing-directory workspaces are disabled".into());
            }
            if spec.backend == BackendKind::Docker && !exec::docker_mountable(path) {
                return Some("a Docker job's directory cannot contain ':'".into());
            }
        }
        None
    }
}

/// Limits saved by a remote change (or any change), read at startup unless
/// the command line or app gave limits of its own.
fn load_share(dir: &std::path::Path) -> Option<Sharing> {
    let s: Sharing = serde_json::from_str(&std::fs::read_to_string(dir.join("share.json")).ok()?).ok()?;
    Some(Sharing { paused: false, ..s })
}

fn save_share(dir: &std::path::Path, s: &Sharing) -> Result<()> {
    write_private(&dir.join("share.json"), &serde_json::to_string(&Sharing { paused: false, ..s.clone() })?)
}

fn exited_id(m: &WorkerMsg) -> Option<JobId> {
    match m {
        WorkerMsg::JobExited { job_id, .. } => Some(job_id.clone()),
        _ => None,
    }
}

fn text(m: &WorkerMsg) -> Message {
    Message::Text(serde_json::to_string(m).unwrap_or_default().into())
}

pub fn hostname() -> String {
    System::host_name().unwrap_or_else(|| "device".into())
}

struct System;

impl System {
    fn host_name() -> Option<String> {
        sysinfo::System::host_name().ok()
    }

    fn os_version() -> String {
        let name = sysinfo::System::name().unwrap_or_default();
        let ver = sysinfo::System::os_version().unwrap_or_default();
        format!("{name} {ver}").trim().to_string()
    }
}

fn load_or_create(path: &std::path::Path, make: impl FnOnce() -> String) -> Result<String> {
    if let Ok(s) = std::fs::read_to_string(path) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Ok(s);
        }
    }
    let v = make();
    std::fs::write(path, &v)?;
    Ok(v)
}

/// What to do about the coordinator address at startup.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolution {
    Use(String),
    Discover,
    Refuse(String),
}

/// Decide where to connect. The token is only ever sent to an address the
/// user gave or one pinned earlier; LAN discovery is for pairing alone.
pub fn resolve_coordinator(explicit: Option<String>, saved: Option<String>, has_token: bool, pairing: bool) -> Resolution {
    if let Some(a) = explicit {
        return Resolution::Use(a);
    }
    if let Some(a) = saved {
        return Resolution::Use(a);
    }
    if pairing && !has_token {
        return Resolution::Discover;
    }
    if has_token {
        return Resolution::Refuse(
            "this worker has a token but no saved coordinator address; pass --coordinator <host:port> once (it is then remembered) \
             rather than sending the token to whoever answers on the LAN"
                .into(),
        );
    }
    Resolution::Refuse("no coordinator: pass --coordinator <host:port>, or --pair <code> to look for one on the LAN".into())
}

/// Remember the coordinator (normalised) so later starts never discover.
fn save_pin(path: &std::path::Path, addr: &str) -> Result<()> {
    let addr = net::base_addr(addr);
    if std::fs::read_to_string(path).map(|s| s.trim() == addr).unwrap_or(false) {
        return Ok(());
    }
    write_private(path, &addr)
}

/// Write a secret file: private from creation (0600 on unix), written to a
/// temp file in the same directory and renamed over the target, so a reader
/// never sees a partial file and the contents are never world-readable.
fn write_private(path: &std::path::Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let tmp = dir.join(format!(".{name}.{}.tmp", mito_proto::new_id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let res = (|| -> std::io::Result<()> {
        let mut f = opts.open(&tmp)?;
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("cannot write {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn agents_in_the_box_join_the_phone_s_own() {
        let host = vec![super::AgentInfo { kind: "codex".into(), path: "/data/codex".into() }];
        let boxed = vec![("claude".to_string(), "/usr/local/bin/claude".to_string()), ("codex".to_string(), "/usr/local/bin/codex".to_string())];
        let all = super::with_box_agents(&host, &boxed);
        let kinds: Vec<(&str, &str)> = all.iter().map(|a| (a.kind.as_str(), a.path.as_str())).collect();
        assert_eq!(kinds, vec![("claude", "/usr/local/bin/claude"), ("codex", "/data/codex")]);
        assert_eq!(super::box_only(&host, &boxed), vec!["claude".to_string()]);
    }

    use super::*;
    use mito_proto::{LogChunk, Stream};

    #[test]
    fn the_main_address_comes_first_then_the_standby() {
        let fb = vec!["10.0.0.9:7070".to_string(), "laptop:7070".to_string()];
        assert_eq!(addresses("laptop:7070", &fb), vec!["laptop:7070".to_string(), "10.0.0.9:7070".to_string()]);
        assert_eq!(addresses("laptop:7070", &[]), vec!["laptop:7070".to_string()]);

        // A failure moves on at once; a whole failed round backs off.
        assert_eq!(next_address(0, 2, false), (1, false));
        assert_eq!(next_address(1, 2, false), (0, true));
        // After a session on the standby ends, home first.
        assert_eq!(next_address(1, 2, true), (0, false));
        // With no fallbacks every failure backs off.
        assert_eq!(next_address(0, 1, false), (0, true));
    }

    #[test]
    fn fallbacks_are_saved_one_per_line() {
        let dir = std::env::temp_dir().join(format!("mito-fallbacks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load_fallbacks(&dir).is_empty());
        std::fs::write(dir.join(FALLBACKS_FILE), "10.0.0.9:7070\n\n desk:7070 \n").unwrap();
        assert_eq!(load_fallbacks(&dir), vec!["10.0.0.9:7070".to_string(), "desk:7070".to_string()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_standby_token_is_never_shown() {
        let s = Status { standby: Some(StandbyGrant("secret-token".into())), ..Default::default() };
        assert!(!format!("{s:?}").contains("secret-token"));
        assert!(!serde_json::to_string(&s).unwrap().contains("secret-token"));
    }

    #[test]
    fn outbox_drops_oldest_output_never_results() {
        let mut o = Outbox { q: VecDeque::new(), output_bytes: 0 };
        let out = |n: usize| WorkerMsg::JobOutput {
            job_id: "j".into(),
            chunk: LogChunk { seq: 0, stream: Stream::Stdout, data: "x".repeat(n), ts_ms: 0 },
        };
        o.push(out(OUTBOX_OUTPUT_CAP - 10));
        o.push(WorkerMsg::JobRejected { job_id: "j".into(), reason: "r".into() });
        o.push(out(100));
        assert_eq!(o.q.len(), 2);
        assert!(matches!(o.q[0], WorkerMsg::JobRejected { .. }));
        assert_eq!(o.output_bytes, 100);
        o.pop();
        o.pop();
        assert_eq!(o.output_bytes, 0);
    }

    #[test]
    fn write_private_overwrites_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("mito-wp-{}", mito_proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("token");
        write_private(&f, "one").unwrap();
        write_private(&f, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn write_private_is_0600_even_over_a_loose_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mito-wp-{}", mito_proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("token");
        std::fs::write(&f, "old").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&f, "new").unwrap();
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_every_branch() {
        let r = |e: Option<&str>, s: Option<&str>, t, p| resolve_coordinator(e.map(Into::into), s.map(Into::into), t, p);
        // explicit always wins
        assert_eq!(r(Some("a:1"), Some("b:2"), true, false), Resolution::Use("a:1".into()));
        assert_eq!(r(Some("a:1"), None, false, true), Resolution::Use("a:1".into()));
        // saved pin used, never discovers
        assert_eq!(r(None, Some("b:2"), true, false), Resolution::Use("b:2".into()));
        assert_eq!(r(None, Some("b:2"), false, true), Resolution::Use("b:2".into()));
        // discovery only for pairing with no token
        assert_eq!(r(None, None, false, true), Resolution::Discover);
        // token without pin: refuse, even when a pair code is also given
        assert!(matches!(r(None, None, true, false), Resolution::Refuse(m) if m.contains("--coordinator")));
        assert!(matches!(r(None, None, true, true), Resolution::Refuse(_)));
        // nothing at all
        assert!(matches!(r(None, None, false, false), Resolution::Refuse(m) if m.contains("--pair")));
    }

    #[test]
    fn pin_round_trips_and_normalises() {
        let dir = std::env::temp_dir().join(format!("mito-pin-{}", mito_proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("coordinator");
        save_pin(&f, "ws://10.0.0.2:7070/ws/worker").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "10.0.0.2:7070");
        save_pin(&f, "10.0.0.3").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "10.0.0.3:7070");
        std::fs::remove_dir_all(&dir).ok();
    }
}
