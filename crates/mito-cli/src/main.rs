mod agent_out;
mod attach;
mod changes_cmd;
mod client;
mod install;
mod mcp;
mod monitor_cmd;
mod schedule;
mod workspace_cmd;

use std::io::Write;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use mito_proto::{AgentRequest, DeviceView, Job, JobKind, JobSpec, JobState, PairRequest, PairResponse, Platform, Stream, WorkspaceSpec};

use client::{Client, Profile, enc, normalize_url};

/// mito: run commands and coding agents across all your devices.
#[derive(Parser)]
#[command(name = "mito", version)]
struct Cli {
    /// Run as a cell, with the access in this file (the worker passes it to
    /// the agent jobs it runs).
    #[arg(long, global = true, value_name = "FILE")]
    cell: Option<std::path::PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum McpCmd {
    /// Add the mito MCP server to your coding agents (Claude Code, Codex,
    /// Gemini CLI, OpenCode), so they can use your devices themselves.
    Install {
        /// claude, codex, gemini, opencode, or all of them that are installed.
        #[arg(long, default_value = "all")]
        agent: String,
        /// Show what would change, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(clap::Args, Clone, Default)]
struct Place {
    /// Run on this device (name or id).
    #[arg(long, short)]
    device: Option<String>,
    /// Run on a device with this platform (linux, macos, windows, android).
    #[arg(long)]
    platform: Option<String>,
    /// Require a device tag (repeatable).
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Require a toolchain on the device, e.g. --needs node (repeatable)
    #[arg(long = "needs")]
    needs: Vec<String>,
    /// Run inside a phone's Linux box (Ubuntu with apt, npm, git…).
    #[arg(long = "linux-box")]
    linux_box: bool,
    /// Memory to reserve (MB).
    #[arg(long)]
    mem: Option<u64>,
    /// CPU cores to reserve.
    #[arg(long)]
    cpu: Option<f32>,
    /// Kill the job after this many seconds.
    #[arg(long)]
    timeout: Option<u64>,
    /// Run it again (up to 5 times, preferring another device) if it fails.
    #[arg(long = "restart-on-fail", value_name = "N")]
    restart_on_fail: Option<u32>,
    /// Kill the job if its processes use more than this much memory (MB).
    #[arg(long)]
    max_mem: Option<u64>,
    /// Clone this git repository into the workspace first.
    #[arg(long)]
    repo: Option<String>,
    /// Work on a copy of this workspace (see `mito workspace`); its changes come back as a diff.
    #[arg(long, short, conflicts_with = "repo")]
    workspace: Option<String>,
    /// Set an environment variable (KEY=VALUE, repeatable).
    #[arg(long = "env", short = 'e')]
    env: Vec<String>,
    /// Remove an inherited environment variable (repeatable).
    #[arg(long = "unset-env")]
    unset_env: Vec<String>,
    /// Re-run elsewhere at most this many times if the device is lost.
    #[arg(long)]
    retries: Option<u32>,
    /// Print the agent's raw event stream instead of a readable summary.
    #[arg(long)]
    raw: bool,
    /// Group this job with others under one orchestrator name (shown in Loom).
    #[arg(long)]
    group: Option<String>,
    /// Submit and print the job id without waiting.
    #[arg(long)]
    detach: bool,
    /// Give the job a terminal and attach to it: full-screen programs work and you can type into it.
    #[arg(long)]
    pty: bool,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Cmd {
    /// Save the coordinator address and token.
    Login {
        #[arg(long)]
        url: String,
        #[arg(long)]
        token: String,
    },
    /// Pair this machine with a coordinator using its 6-digit code.
    Pair {
        #[arg(long)]
        url: String,
        code: String,
    },
    /// Cluster overview: devices, capacity and jobs.
    Status,
    /// List devices.
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// Run a command on some device. One argument runs through the shell.
    Run {
        #[command(flatten)]
        place: Place,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Spawn a coding agent (claude, codex, opencode, gemini, aider…) with a prompt.
    Agent {
        agent: String,
        prompt: String,
        #[command(flatten)]
        place: Place,
        /// Extra arguments passed to the agent CLI.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Carry on from a finished agent job: same device and workspace, its session resumed.
    Continue {
        id: String,
        prompt: String,
        /// Let it do more than before, as Claude's own rule, e.g. "Bash(npm test *)" (repeatable).
        #[arg(long)]
        allow: Vec<String>,
        /// Kill the new job after this many seconds.
        #[arg(long)]
        timeout: Option<u64>,
        /// Print the agent's raw event stream instead of a readable summary.
        #[arg(long)]
        raw: bool,
        /// Submit and print the job id without waiting.
        #[arg(long)]
        detach: bool,
    },
    /// List agent sessions (chains of continued jobs), most recent first.
    Sessions {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Wait for a job to finish, then print how it went and its answer. Agents run
    /// this in the background to be told when work on another device is done.
    Wait { id: String },
    /// Use a running job's terminal (started with --pty). Ctrl-] then d detaches.
    Attach { id: String },
    /// List jobs, newest first.
    Jobs {
        #[arg(long)]
        state: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show one job.
    Job { id: String },
    /// Print a job's output; -f to follow it live.
    Logs {
        id: String,
        #[arg(long, short)]
        follow: bool,
        /// Print an agent's raw events instead of a readable summary.
        #[arg(long)]
        raw: bool,
    },
    /// Show what a job changed in its git workspace, as a patch.
    Diff {
        id: String,
        /// Only list the changed files.
        #[arg(long)]
        stat: bool,
    },
    /// Take a job's changes out of its workspace's folder again; later ones stay.
    Undo { id: String },
    /// Apply what a job changed: to its workspace's folder, or for a job with
    /// --repo, to the git repository you are in.
    Apply {
        id: String,
        /// Only check that it would apply.
        #[arg(long)]
        check: bool,
    },
    /// Cancel a job.
    Cancel { id: String },
    /// Freeze a running job in place (keeps its memory, frees its CPU).
    Pause { id: String },
    /// Let a paused job carry on.
    Resume { id: String },
    /// Stop placing new work on a device (running jobs finish).
    Drain {
        device: String,
        /// Resume placing work there.
        #[arg(long)]
        undo: bool,
    },
    /// Clear a device's caches: finished job folders, snapshots, Linux box
    /// package caches and /tmp. Needs an admin token.
    Clean {
        device: String,
        /// Only these (comma-separated: workspaces, snapshots, box-packages, box-tmp).
        #[arg(long, value_delimiter = ',')]
        what: Vec<String>,
        /// Only show what would be freed.
        #[arg(long)]
        dry_run: bool,
    },
    /// Change how much memory, CPU and disk a device gives Mitochondria (admin token).
    Share {
        device: String,
        /// Most memory Mitochondria's jobs may use there, e.g. 2G or 1500M.
        #[arg(long, value_parser = parse_size_mb)]
        mem: Option<u64>,
        /// Most CPU cores Mitochondria's jobs may reserve there.
        #[arg(long)]
        cpus: Option<f32>,
        /// Most disk Mitochondria's workspaces may take up there, e.g. 20G.
        #[arg(long, value_parser = parse_size_mb)]
        disk: Option<u64>,
        /// Remove every limit.
        #[arg(long, conflicts_with_all = ["mem", "cpus", "disk"])]
        no_limit: bool,
    },
    /// Print a fresh pairing code for adding a device (default) or a controller.
    PairCode {
        /// What the new device may do: worker (share its compute), client
        /// (submit and watch jobs: a phone app, the CLI) or admin.
        #[arg(long, default_value = "worker")]
        role: String,
    },
    /// Workspaces: a folder of yours, with one or several projects, that every device works on.
    #[command(visible_alias = "ws")]
    Workspace {
        #[command(subcommand)]
        cmd: workspace_cmd::WorkspaceCmd,
    },
    /// Scheduled jobs: run a command or agent later, once or on a repeat.
    Schedule {
        #[command(subcommand)]
        cmd: schedule::SchedCmd,
    },
    /// Serve the Model Context Protocol on stdio for agents, or `install` it into them.
    Mcp {
        #[command(subcommand)]
        action: Option<McpCmd>,
    },
    /// Runs: each orchestrator session and the jobs it started.
    Runs {
        #[arg(long)]
        json: bool,
    },
    /// The agents in a run, on every device.
    Peers {
        /// The run (default: this cell's, else the most recent).
        #[arg(long)]
        run: Option<String>,
    },
    /// Send a message to an agent in a run: a job id, parent, orchestrator, or run (everyone).
    Send {
        to: String,
        text: String,
        #[arg(long)]
        run: Option<String>,
    },
    /// Read your messages in a run.
    Inbox {
        #[arg(long)]
        run: Option<String>,
        /// Wait up to this many seconds for one to arrive.
        #[arg(long, default_value_t = 0)]
        wait: u64,
        /// Every message in the run, without marking anything read.
        #[arg(long)]
        all: bool,
    },
    /// The device that takes over if this coordinator goes away (it keeps a
    /// copy, needs the desktop app). No device: show it.
    Standby {
        device: Option<String>,
        /// No standby.
        #[arg(long, conflicts_with = "device")]
        off: bool,
    },
    /// Run a finished job again from the start, in the same run.
    Restart {
        id: String,
        /// Run it on this device instead.
        #[arg(long, short)]
        device: Option<String>,
    },
    #[command(flatten)]
    Monitor(monitor_cmd::MonitorCmd),
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    // Boxed: the command futures are large, and the main thread's stack is small on Windows.
    match Box::pin(run(cli)).await {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("mito: {e:#}");
            std::process::exit(2);
        }
    }
}

async fn run(cli: Cli) -> Result<i32> {
    if let Some(path) = &cli.cell {
        client::set_cell(path)?;
    }
    match cli.cmd {
        Cmd::Mcp { action: Some(McpCmd::Install { agent, dry_run }) } => {
            for line in install::install(&agent, dry_run)? {
                println!("{line}");
            }
            if !dry_run {
                println!("Restart your agents to load it. They also need this computer logged in: `mito pair` or `mito login`.");
            }
            Ok(0)
        }
        Cmd::Login { url, token } => {
            let p = Profile { url: normalize_url(&url), token, fallbacks: vec![] };
            let c = Client::new(&p);
            let s = c.summary().await?;
            p.save()?;
            println!("Logged in to {} ({} of {} devices online).", c.base(), s.devices_online, s.devices_total);
            Ok(0)
        }
        Cmd::Pair { url, code } => {
            let base = normalize_url(&url);
            let name = format!("mito-cli@{}", std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "host".into()));
            let resp = reqwest::Client::new()
                .post(format!("{base}/api/pair"))
                .json(&PairRequest { code, client_name: Some(name) })
                .send()
                .await?;
            if !resp.status().is_success() {
                bail!("pairing refused: {}", resp.text().await.unwrap_or_default());
            }
            let paired = resp.json::<PairResponse>().await?;
            let token = paired.token;
            if !paired.role.can_use_api() {
                // Saving it would replace a working login with one that can't use the API.
                bail!(
                    "this code gave a {} token, which cannot control jobs, so it was not saved; ask for a client code (mito pair-code --role client)",
                    paired.role.as_str()
                );
            }
            Profile { url: base.clone(), token, fallbacks: vec![] }.save()?;
            println!("Paired with {base}.");
            Ok(0)
        }
        cmd => {
            let c = Client::new(&Profile::load()?);
            Box::pin(dispatch(&c, cmd)).await
        }
    }
}

async fn dispatch(c: &Client, cmd: Cmd) -> Result<i32> {
    match cmd {
        Cmd::Status => {
            let s = c.summary().await?;
            println!(
                "{} of {} devices online · {} cores · {} free of {} · {} reserved by jobs",
                s.devices_online,
                s.devices_total,
                s.cpu_cores,
                gb(s.mem_available_mb),
                gb(s.mem_total_mb),
                gb(s.mem_reserved_mb)
            );
            println!("jobs: {} queued, {} running, {} finished", s.jobs_queued, s.jobs_running, s.jobs_finished);
            if s.serving_as_standby {
                println!("this is the standby, serving while the main machine is away");
            }
            let devices = c.devices().await?;
            if !s.serving_as_standby
                && let Some(id) = &s.standby
            {
                let d = devices.iter().find(|d| &d.info.device_id == id).map_or(id.as_str(), |d| d.info.name.as_str());
                println!("standby: {d}{}", s.fallbacks.first().map(|a| format!(" (takes over at {a})")).unwrap_or_default());
            }
            println!();
            print_devices(&devices);
            Ok(0)
        }
        Cmd::Devices { json } => {
            let d = c.devices().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&d)?);
            } else {
                print_devices(&d);
            }
            Ok(0)
        }
        Cmd::Run { place, command } => {
            let kind = if command.len() == 1 {
                JobKind::Shell { script: command[0].clone() }
            } else {
                JobKind::Command { program: command[0].clone(), args: command[1..].to_vec() }
            };
            let mut spec = JobSpec::new(kind);
            apply(&mut spec, &place)?;
            submit_and_follow(c, &spec, place.detach, place.raw).await
        }
        Cmd::Agent { agent, prompt, place, args } => {
            let req = AgentRequest {
                agent,
                prompt,
                args,
                device: None,
                repo: None,
                mem_mb: None,
                timeout_secs: None,
                env: Default::default(),
                unset_env: vec![],
            };
            let mut spec = req.into_spec();
            let default_mem = spec.resources.mem_mb;
            apply(&mut spec, &place)?;
            if place.mem.is_none() {
                spec.resources.mem_mb = default_mem;
            }
            submit_and_follow(c, &spec, place.detach, place.raw).await
        }
        Cmd::Continue { id, prompt, allow, timeout, raw, detach } => {
            let job = c.continue_job(&id, &prompt, timeout, &allow).await?;
            follow_job(c, &job, detach, raw).await
        }
        Cmd::Sessions { limit, json } => {
            let list: Vec<mito_proto::Session> = c.get(&format!("/api/sessions?limit={limit}")).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print_sessions(&list);
            }
            Ok(0)
        }
        Cmd::Wait { id } => mcp::wait_command(c, &id).await,
        Cmd::Attach { id } => attach::attach(c, &id).await,
        Cmd::Jobs { state, limit, json } => {
            let jobs = c.jobs(state.as_deref(), limit).await?;
            let names = device_names(c).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&jobs)?);
                return Ok(0);
            }
            println!("{:<13} {:<16} {:<14} {:>7}  WHAT", "ID", "STATE", "DEVICE", "MEM");
            for j in jobs {
                println!(
                    "{:<13} {:<16} {:<14} {:>7}  {}",
                    j.id,
                    j.state.as_str(),
                    j.device_id.as_ref().map(|d| names.get(d).cloned().unwrap_or_else(|| d.clone())).unwrap_or_else(|| "-".into()),
                    format!("{}M", j.spec.resources.mem_mb),
                    trunc(&j.spec.kind.summary(), 60)
                );
            }
            Ok(0)
        }
        Cmd::Job { id } => {
            print_job(&c.job(&id).await?);
            Ok(0)
        }
        Cmd::Logs { id, follow, raw } => {
            let mut out = Printer::new(raw);
            if follow {
                let job = c.follow(&id, |ch| out.feed(ch)).await?;
                out.finish();
                Ok(exit_code(&job))
            } else {
                c.logs_from(&id, None, |ch| out.feed(ch)).await?;
                out.finish();
                Ok(0)
            }
        }
        Cmd::Diff { id, stat } => changes_cmd::diff(c, &id, stat).await,
        Cmd::Undo { id } => changes_cmd::undo(c, &id).await,
        Cmd::Apply { id, check } => changes_cmd::apply(c, &id, check).await,
        Cmd::Cancel { id } => {
            let j = c.cancel(&id).await?;
            println!("{} {}", j.id, j.state.as_str());
            Ok(0)
        }
        Cmd::Pause { id } => pause_or_resume(c, &id, true).await,
        Cmd::Resume { id } => pause_or_resume(c, &id, false).await,
        Cmd::Drain { device, undo } => {
            let d: DeviceView = c.post(&format!("/api/devices/{}/drain", enc(&device)), &serde_json::json!({ "drain": !undo })).await?;
            println!("{} is {}", d.info.name, if d.draining { "draining" } else { "accepting work" });
            Ok(0)
        }
        Cmd::Clean { device, what, dry_run } => {
            let kinds = what
                .iter()
                .map(|w| mito_proto::CleanKind::parse(w).ok_or_else(|| anyhow::anyhow!("unknown cache '{w}' (workspaces, snapshots, box-packages, box-tmp)")))
                .collect::<Result<Vec<_>, _>>()?;
            let body = mito_proto::CleanRequest { kinds, dry_run };
            let r: mito_proto::CleanResponse = c.post(&format!("/api/devices/{}/clean", enc(&device)), &body).await?;
            for i in &r.items {
                println!("{:<13} {:>6} MB{}", i.kind.as_str(), i.mb, if i.in_use { "  (in use)" } else { "" });
            }
            for s in &r.report.skipped {
                println!("skipped {s}");
            }
            println!("{} {} MB", if dry_run { "would free" } else { "freed" }, r.report.freed_mb);
            Ok(0)
        }
        Cmd::Share { device, mem, cpus, disk, no_limit } => {
            let cur: DeviceView = c.get(&format!("/api/devices/{}", enc(&device))).await?;
            let mut share = cur.resources.share.clone();
            if no_limit {
                share = mito_proto::Share::default();
            } else {
                anyhow::ensure!(mem.is_some() || cpus.is_some() || disk.is_some(), "say what to change: --mem, --cpus, --disk or --no-limit");
                share.mem_mb = mem.or(share.mem_mb);
                share.cpus = cpus.or(share.cpus);
                share.disk_mb = disk.or(share.disk_mb);
            }
            let _: DeviceView = c.put(&format!("/api/devices/{}/share", enc(&device)), &share).await?;
            let opt = |v: Option<u64>| v.map(gb).unwrap_or_else(|| "no limit".into());
            println!(
                "{}: memory {}, cpus {}, disk {}",
                cur.info.name,
                opt(share.mem_mb),
                share.cpus.map(|c| c.to_string()).unwrap_or_else(|| "all".into()),
                opt(share.disk_mb)
            );
            Ok(0)
        }
        Cmd::PairCode { role } => {
            let v: serde_json::Value = c.post("/api/pair/code", &serde_json::json!({ "role": role })).await?;
            let code = v["code"].as_str().unwrap_or("?");
            println!("Pairing code: {code}  ({role}; valid 10 minutes)");
            let base = c.base();
            let addr = base.trim_start_matches("http://").trim_start_matches("https://");
            if role == "worker" {
                println!("On the new device: mito-worker --coordinator {addr} --pair {code}");
            } else {
                println!("On the new device: mito pair --url {} {code}", c.base());
            }
            Ok(0)
        }
        Cmd::Workspace { cmd } => workspace_cmd::dispatch(c, cmd).await,
        Cmd::Schedule { cmd } => schedule::dispatch(c, cmd).await,
        Cmd::Mcp { action: None } => {
            mcp::serve(c.clone()).await?;
            Ok(0)
        }
        Cmd::Mcp { action: Some(McpCmd::Install { .. }) } => unreachable!(),
        Cmd::Runs { json } => {
            let runs: Vec<mito_proto::RunView> = c.get("/api/runs").await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else if runs.is_empty() {
                println!("No runs yet. They start when an agent uses mito (mito mcp install).");
            } else {
                for r in &runs {
                    let who = r.agent.clone().unwrap_or_else(|| "orchestrator".into());
                    let state = if r.alive { "running" } else { "stopped" };
                    let mail = if r.unread > 0 { format!(" · {} unread", r.unread) } else { String::new() };
                    println!(
                        "{}  {who} on {} ({state}) · {} running, {} queued, {} done, {} failed{mail}",
                        r.id,
                        r.device.as_deref().unwrap_or("?"),
                        r.running,
                        r.queued,
                        r.succeeded,
                        r.failed
                    );
                }
            }
            Ok(0)
        }
        Cmd::Peers { run } => {
            let run = pick_run(c, run).await?;
            let peers: Vec<mito_proto::Peer> = c.get(&format!("/api/runs/{}/peers", enc(&run))).await?;
            println!("run {run}");
            for p in peers {
                println!("{:<14} {:<9} {:<10} {:<12} {}", p.id, p.agent, p.state, p.device.unwrap_or_default(), p.title);
            }
            Ok(0)
        }
        Cmd::Send { to, text, run } => {
            let run = pick_run(c, run).await?;
            let from = if mcp::caller_job().is_some() { None } else { Some("user") };
            let m: mito_proto::Message = c.post(&format!("/api/runs/{}/messages", enc(&run)), &serde_json::json!({ "to": to, "text": text, "from": from })).await?;
            eprintln!("mito: sent to {} in {run}", m.to);
            Ok(0)
        }
        Cmd::Inbox { run, wait, all } => {
            let run = pick_run(c, run).await?;
            let msgs: Vec<mito_proto::Message> = if all {
                c.get(&format!("/api/runs/{}/messages", enc(&run))).await?
            } else {
                let me = mcp::caller_job().unwrap_or_else(|| "user".into());
                c.get_waiting(&format!("/api/runs/{}/inbox?as={}&wait={}", enc(&run), enc(&me), wait.min(120)), wait.min(120)).await?
            };
            if msgs.is_empty() {
                eprintln!("mito: no new messages in {run}");
            }
            for m in msgs {
                println!("{} → {}: {}", m.from, m.to, m.text);
            }
            Ok(0)
        }
        Cmd::Standby { device, off } => {
            let s: mito_proto::ClusterSummary = if off || device.is_some() {
                c.post("/api/standby", &mito_proto::SetStandby { device: if off { None } else { device } }).await?
            } else {
                c.summary().await?
            };
            if s.serving_as_standby {
                println!("This is the standby, serving while the main machine is away.");
            }
            let name = match &s.standby {
                Some(id) => Some(device_name(c, id).await),
                None => None,
            };
            match (&name, s.fallbacks.first()) {
                (None, _) => println!("No standby. Choose a device with the desktop app: mito standby <device>"),
                (Some(d), Some(addr)) => println!("Standby: {d}, keeping a copy; takes over at {addr} if this machine goes away."),
                (Some(d), None) => println!("Standby: {d}. It hasn't pulled a copy yet (it needs the desktop app running)."),
            }
            Ok(0)
        }
        Cmd::Restart { id, device } => {
            let j: mito_proto::Job = c.post(&format!("/api/jobs/{}/restart", enc(&id)), &serde_json::json!({ "device": device })).await?;
            println!("{} {} (restarted from {id})", j.id, j.state.as_str());
            Ok(0)
        }
        Cmd::Monitor(m) => monitor_cmd::run(c, m).await,
        Cmd::Login { .. } | Cmd::Pair { .. } => unreachable!(),
    }
}

/// A device's name for people, falling back to its id.
async fn device_name(c: &Client, id: &str) -> String {
    c.devices().await.ok().and_then(|ds| ds.into_iter().find(|d| d.info.device_id == id)).map(|d| d.info.name).unwrap_or_else(|| id.to_string())
}

/// The run a command is about: the one given, this cell's, or the most recent.
async fn pick_run(c: &Client, run: Option<String>) -> Result<String> {
    if let Some(r) = run {
        return Ok(r);
    }
    if mcp::caller_job().is_some() || mcp::inherited_group().is_some() {
        return Ok(mcp::session_group());
    }
    let runs: Vec<mito_proto::RunView> = c.get("/api/runs").await?;
    runs.first().map(|r| r.id.clone()).ok_or_else(|| anyhow::anyhow!("no runs yet; pass --run"))
}

fn apply(spec: &mut JobSpec, p: &Place) -> Result<()> {
    spec.placement.device = p.device.clone();
    if let Some(pl) = &p.platform {
        spec.placement.platform = Some(Platform::parse(pl).ok_or_else(|| anyhow::anyhow!("unknown platform {pl}"))?);
    }
    spec.placement.tags = p.tags.clone();
    spec.placement.needs = p.needs.clone();
    if p.linux_box {
        spec.backend = mito_proto::BackendKind::LinuxBox;
    }
    if let Some(m) = p.mem {
        spec.resources.mem_mb = m;
    }
    if let Some(cpu) = p.cpu {
        spec.resources.cpu = cpu;
    }
    spec.limits.timeout_secs = p.timeout;
    if let Some(n) = p.restart_on_fail {
        spec.restart_on_fail = n;
    }
    // From inside an agent running under mito, new jobs join its run as its children.
    if mcp::caller_job().is_some() || mcp::inherited_group().is_some() {
        mcp::stamp(spec);
    }
    spec.limits.max_mem_mb = p.max_mem;
    if let Some(url) = &p.repo {
        spec.workspace = WorkspaceSpec::Git { url: url.clone(), rev: None };
    } else if let Some(name) = &p.workspace {
        spec.workspace = WorkspaceSpec::named(name);
    }
    for kv in &p.env {
        let (k, v) = kv.split_once('=').ok_or_else(|| anyhow::anyhow!("--env expects KEY=VALUE"))?;
        spec.env.insert(k.to_string(), v.to_string());
    }
    spec.unset_env = p.unset_env.clone();
    if p.pty {
        let (cols, rows) = attach::local_size();
        spec.pty = Some(mito_proto::PtySize { cols, rows });
    }
    if let Some(r) = p.retries {
        spec.max_retries = r;
    }
    spec.group = p.group.clone();
    spec.parent = std::env::var("MITO_JOB_ID").ok().filter(|v| !v.is_empty());
    Ok(())
}

async fn submit_and_follow(c: &Client, spec: &JobSpec, detach: bool, raw: bool) -> Result<i32> {
    let job = c.submit(spec).await?;
    follow_job(c, &job, detach, raw).await
}

/// Print a just-submitted job's output until it ends (or its id, with `detach`).
async fn follow_job(c: &Client, job: &Job, detach: bool, raw: bool) -> Result<i32> {
    if detach {
        println!("{}", job.id);
        return Ok(0);
    }
    eprintln!("mito: job {} submitted ({} MB)", job.id, job.spec.resources.mem_mb);
    if job.spec.pty.is_some() {
        return attach::attach(c, &job.id).await;
    }
    // Ctrl-C stops the remote job too, as it would a local command.
    let mut out = Printer::new(raw);
    let job = tokio::select! {
        r = c.follow(&job.id, |ch| out.feed(ch)) => r?,
        _ = tokio::signal::ctrl_c() => {
            eprintln!("\nmito: cancelling job {}", job.id);
            match c.cancel(&job.id).await {
                Ok(_) => return Ok(130),
                Err(e) => bail!("could not cancel job {}: {e:#}; it may still be running (mito cancel {})", job.id, job.id),
            }
        }
    };
    out.finish();
    let names = device_names(c).await;
    eprintln!(
        "mito: job {} {} on {}{}",
        job.id,
        job.state.as_str(),
        job.device_id.as_ref().map(|d| names.get(d).cloned().unwrap_or_else(|| d.clone())).unwrap_or_else(|| "-".into()),
        job.error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
    );
    Ok(exit_code(&job))
}

async fn device_names(c: &Client) -> std::collections::HashMap<String, String> {
    c.devices().await.unwrap_or_default().into_iter().map(|d| (d.info.device_id, d.info.name)).collect()
}

fn exit_code(job: &Job) -> i32 {
    match job.state {
        JobState::Succeeded => 0,
        _ => job.exit_code.filter(|c| *c != 0).unwrap_or(1),
    }
}

/// Prints job output. On a terminal, an agent's event lines become readable
/// steps; elsewhere (pipes, `--raw`) everything is passed through unchanged.
struct Printer {
    pretty: bool,
    partial: String,
}

impl Printer {
    fn new(raw: bool) -> Printer {
        use std::io::IsTerminal;
        Printer { pretty: !raw && std::io::stdout().is_terminal(), partial: String::new() }
    }

    fn feed(&mut self, chunk: &mito_proto::LogChunk) {
        match chunk.stream {
            Stream::Stdout if self.pretty => {
                self.partial.push_str(&chunk.data);
                while let Some(i) = self.partial.find('\n') {
                    let line: String = self.partial.drain(..=i).collect();
                    if let Some(p) = agent_out::pretty_line(&line) {
                        println!("{p}");
                    }
                }
            }
            Stream::Stdout => {
                print!("{}", chunk.data);
                let _ = std::io::stdout().flush();
            }
            Stream::Stderr => eprint!("{}", chunk.data),
            Stream::System => eprint!("\x1b[2m[mito] {}\x1b[0m", chunk.data),
        }
    }

    /// Print a last line that had no newline.
    fn finish(&mut self) {
        if !self.partial.is_empty()
            && let Some(p) = agent_out::pretty_line(&std::mem::take(&mut self.partial))
        {
            println!("{p}");
        }
    }
}

fn print_sessions(list: &[mito_proto::Session]) {
    if list.is_empty() {
        println!("no agent sessions yet (mito agent claude \"...\")");
        return;
    }
    println!("{:<13} {:<9} {:<10} {:<14} {:>4}  {:<5}  TITLE", "ID", "AGENT", "STATE", "DEVICE", "JOBS", "AGO");
    let now = chrono::Utc::now();
    for s in list {
        let ago = chrono::DateTime::parse_from_rfc3339(&s.updated_at).map(|t| ago(now.signed_duration_since(t).num_seconds())).unwrap_or_else(|_| "-".into());
        println!(
            "{:<13} {:<9} {:<10} {:<14} {:>4}  {:<5}  {}{}",
            s.id,
            trunc(&s.agent, 9),
            s.state.as_str(),
            trunc(s.device_name.as_deref().or(s.device_id.as_deref()).unwrap_or("-"), 14),
            s.jobs.len(),
            ago,
            trunc(&s.title, 50),
            if s.resumable { "" } else { "  (can't continue)" }
        );
    }
    println!("\nmito continue <id> \"<prompt>\"   carry on from a session's newest job");
}

fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 90 => format!("{s}s"),
        s if s < 90 * 60 => format!("{}m", s / 60),
        s if s < 36 * 3600 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

fn print_devices(devices: &[DeviceView]) {
    println!("{:<16} {:<8} {:<8} {:>5} {:>17} {:>11} {:>6} {:>5} {:<8} AGENTS", "DEVICE", "STATE", "OS", "CPU", "MEMORY FREE/TOTAL", "SCHEDULABLE", "MITO", "JOBS", "BATTERY");
    for d in devices {
        let state = if !d.online {
            "offline"
        } else if d.draining {
            "draining"
        } else if !d.resources.accepting {
            "paused"
        } else {
            "online"
        };
        let battery = d
            .resources
            .battery
            .as_ref()
            .map(|b| format!("{:.0}%{}", b.percent, if b.charging { "+" } else { "" }))
            .unwrap_or_else(|| "-".into());
        let agents: Vec<&str> = d.info.agents.iter().map(|a| a.kind.as_str()).collect();
        println!(
            "{:<16} {:<8} {:<8} {:>5} {:>17} {:>11} {:>6} {:>5} {:<8} {}",
            trunc(&d.info.name, 16),
            state,
            d.info.platform.as_str(),
            d.resources.cpu_cores,
            format!("{}/{}", gb(d.resources.mem_available_mb), gb(d.resources.mem_total_mb)),
            gb(d.schedulable_mb),
            if d.online { gb(d.resources.mito_mem_mb) } else { "-".into() },
            d.running_jobs.len(),
            battery,
            if agents.is_empty() { "-".into() } else { agents.join(",") }
        );
        if let Some(why) = &d.resources.not_accepting_reason {
            println!("{:<16} └ {why}", "");
        }
    }
}

fn print_job(j: &Job) {
    println!("id         {}", j.id);
    println!("state      {}", j.state.as_str());
    println!("what       {}", j.spec.kind.summary());
    println!("device     {}", j.device_id.as_deref().unwrap_or("-"));
    println!("attempt    {}", j.attempt);
    println!("reserved   {} MB, {} cpu", j.spec.resources.mem_mb, j.spec.resources.cpu);
    if let Some(m) = j.mem_now_mb {
        println!("mem now    {m} MB");
    }
    if let Some(p) = j.peak_mem_mb {
        println!("peak mem   {p} MB");
    }
    if let Some(c) = j.exit_code {
        println!("exit code  {c}");
    }
    if let Some(e) = &j.error {
        println!("error      {e}");
    }
    if let Some(r) = &j.pending_reason {
        println!("waiting    {r}");
    }
    if let Some(ch) = &j.changes {
        let hint = if ch.is_empty() || ch.too_large { String::new() } else { format!("  (mito diff {0} · mito apply {0})", j.id) };
        println!("changes    {ch}{hint}");
    }
}

/// "6G", "1500M" or a plain number of MB.
fn parse_size_mb(s: &str) -> Result<u64, String> {
    let t = s.trim().to_ascii_lowercase();
    let t = t.strip_suffix('b').unwrap_or(&t);
    let (num, mult) = match t.chars().last() {
        Some('g') => (&t[..t.len() - 1], 1024.0),
        Some('m') => (&t[..t.len() - 1], 1.0),
        _ => (t, 1.0),
    };
    let v: f64 = num.trim().parse().map_err(|_| format!("not a size: {s} (try 2G or 1500M)"))?;
    if v <= 0.0 {
        return Err("size must be positive".into());
    }
    Ok((v * mult).round() as u64)
}

fn gb(mb: u64) -> String {
    if mb >= 1024 { format!("{:.1}G", mb as f64 / 1024.0) } else { format!("{mb}M") }
}

fn trunc(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// Ask for a pause or resume, then wait for the device to confirm it.
async fn pause_or_resume(c: &Client, id: &str, paused: bool) -> anyhow::Result<i32> {
    let want = if paused { mito_proto::JobState::Paused } else { mito_proto::JobState::Running };
    let mut j = c.set_paused(id, paused).await?;
    for _ in 0..50 {
        if j.state == want || j.state.is_terminal() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        j = c.job(id).await?;
    }
    println!("{} {}", j.id, j.state.as_str());
    Ok(if j.state == want { 0 } else { 1 })
}
