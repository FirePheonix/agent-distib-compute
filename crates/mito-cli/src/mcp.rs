//! `mito mcp`: a Model Context Protocol server on stdio.
//!
//! Lets any MCP-capable agent (Claude Code, Codex, OpenCode…) see your
//! devices and their free resources, run commands and spawn other agents on
//! them, and collect the results. Register it with e.g.
//! `claude mcp add mito -- mito mcp`.

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use crate::agent_out;
use mito_proto::{AgentRequest, Job, JobSpec, Platform};

use crate::client::Client;

const PROTOCOL: &str = "2025-06-18";

/// Longest a tool call waits for a job before returning it unfinished.
const MAX_WAIT_SECS: u64 = 3600;

/// Serve until stdin closes. Each request runs in its own task, so a long
/// `mito_run` doesn't hold up `ping` or `mito_cancel`, and a client's
/// `notifications/cancelled` stops the request it names.
pub async fn serve(client: Client) -> Result<()> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    let mut input = BufReader::new(tokio::io::stdin());
    let stdout = Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let running: Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>> = Arc::default();
    let mut tasks = tokio::task::JoinSet::new();
    let beat = tokio::spawn(heartbeat(client.clone()));
    // Learn where the standby is now, so the tools carry on if the main machine goes away.
    tokio::spawn({
        let client = client.clone();
        async move {
            let _ = client.summary().await;
        }
    });
    let mut buf = Vec::new();
    loop {
        while tasks.try_join_next().is_some() {}
        buf.clear();
        if input.read_until(b'\n', &mut buf).await? == 0 {
            break;
        }
        // One bad byte must not end the session.
        let line = String::from_utf8_lossy(&buf).into_owned();
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(msg) = serde_json::from_str::<Value>(&line)
            && msg.get("method").and_then(|m| m.as_str()) == Some("notifications/cancelled")
        {
            if let Some(req) = msg.pointer("/params/requestId")
                && let Some(task) = running.lock().unwrap().remove(&req.to_string())
            {
                task.abort();
            }
            continue;
        }
        let key = serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").map(|id| id.to_string()));
        let (client, stdout, running2, key2) = (client.clone(), stdout.clone(), running.clone(), key.clone());
        // Hold the map while spawning, so a quick request can't remove its
        // entry before it is inserted.
        let mut map = running.lock().unwrap();
        let task = tasks.spawn(async move {
            let reply = Box::pin(handle(&client, &line)).await;
            if let Some(k) = &key2 {
                running2.lock().unwrap().remove(k);
            }
            if let Some(reply) = reply {
                let mut out = stdout.lock().await;
                let _ = out.write_all(format!("{reply}\n").as_bytes()).await;
                let _ = out.flush().await;
            }
        });
        if let Some(k) = key {
            map.insert(k, task);
        }
    }
    // stdin closed: answer what was already asked before exiting.
    while tasks.join_next().await.is_some() {}
    beat.abort();
    Ok(())
}

/// One JSON-RPC message in, at most one out (notifications get none).
pub async fn handle(client: &Client, line: &str) -> Option<Value> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
    };
    if !req.is_object() {
        // Batches were removed from MCP in 2025-06-18; anything else isn't a request.
        return Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "expected a single JSON-RPC request object" } }));
    }
    let id = req.get("id").cloned()?;
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => {
            if let Some(name) = params.pointer("/clientInfo/name").and_then(|v| v.as_str())
                && let Ok(mut slot) = CLIENT_NAME.write()
            {
                *slot = Some(name.to_string());
                drop(slot);
                BEAT_NOW.notify_one();
            }
            Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mito", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Mitochondria runs work on the user's own devices (laptops, desktops, phones). \
                Check mito_devices for free memory, installed agents and toolchains (node, python, go…), then use \
                mito_run or mito_spawn_agent; pass needs: [\"node\"] when the work needs a toolchain. A phone with its \
                Linux box runs coding agents installed there (mito_devices lists them) and repository jobs, slower than a computer; \
                send it smaller tasks, or name it with device. Each job is an independent process on one device; memory is not pooled. \
                The agents you start are cells of your run: they can message you (read mito_inbox) and each \
                other (mito_peers, mito_send). \
                While a job is unfinished its result has when_done: do as it says instead of calling mito_job over and over. \
                If a result has needs_permission, tell the user what the agent was refused and ask; if they agree, mito_continue \
                the job with allow. If an earlier orchestrator stopped, mito_runs and mito_adopt pick its run up.",
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(match Box::pin(call(client, name, &args)).await {
                Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }] }),
                Err(e) => json!({ "content": [{ "type": "text", "text": format!("error: {e:#}") }], "isError": true }),
            })
        }
        _ => Err(json!({ "code": -32601, "message": format!("method not found: {method}") })),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    })
}

fn tools() -> Value {
    let placement = json!({
        "device": { "type": "string", "description": "Device name or id; omit to let the scheduler choose." },
        "platform": { "type": "string", "enum": ["linux", "macos", "windows", "android"] },
        "linux_box": { "type": "boolean", "description": "Run inside a phone's Linux box (Ubuntu with apt, npm, git…). Only devices with \"linux_box\": true can; shell commands only." },
        "needs": { "type": "array", "items": { "type": "string", "enum": mito_proto::TOOLCHAINS }, "description": "Toolchains the device must have, by name as mito_devices lists them." },
        "mem_mb": { "type": "integer", "description": "Memory to reserve on the device (MB)." },
        "timeout_secs": { "type": "integer" },
        "restart_on_fail": { "type": "integer", "description": "Run it again (up to 5 times, preferring another device) if it fails." },
        "wait_secs": { "type": "integer", "description": "How long to wait for the result. Best left out: an agent then returns at once with when_done if you can be woken, and anything else waits up to 120 s." }
    });
    let allow = json!({ "type": "array", "items": { "type": "string" }, "description": "Claude only: permissions beyond editing its workspace, as Claude Code rules, e.g. [\"Bash(npm test *)\"]. Ask the user before granting any they haven't already agreed to, and keep each as narrow as the task needs." });
    let with = |extra: Value| {
        let mut p = placement.clone();
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        p
    };
    json!([
        {
            "name": "mito_devices",
            "description": "List the user's devices: phone or computer, platform, CPU, total/free/schedulable memory, battery, installed coding agents, toolchains with versions (node, python, go…) and running jobs.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "mito_run",
            "description": "Run a shell command on one of the user's devices in a fresh, isolated workspace. Returns the job and its output.",
            "inputSchema": { "type": "object", "required": ["command"], "properties": with(json!({
                "command": { "type": "string", "description": "Shell script (sh on Linux/macOS/Android, cmd on Windows)." },
                "repo": { "type": "string", "description": "Git URL to clone into the workspace first." },
                "workspace": { "type": "string", "description": "A workspace from mito_workspaces: the device works on a copy of that folder as it is now on the main computer, uncommitted work included, and only fetches what changed." }
            })) }
        },
        {
            "name": "mito_spawn_agent",
            "description": "Start a CLI coding agent (claude, codex, opencode, gemini, aider…) non-interactively with a prompt on a device that has it installed. It may edit files in its own workspace (they come back with mito_diff); anything else it needs permission for is refused and listed in needs_permission.",
            "inputSchema": { "type": "object", "required": ["agent", "prompt"], "properties": with(json!({
                "agent": { "type": "string" },
                "prompt": { "type": "string" },
                "repo": { "type": "string", "description": "Git URL to clone into the agent's workspace. Pass it when the task changes files (its edits come back as a diff, see mito_diff) or has to read the code. Not needed in a workspace." },
                "workspace": { "type": "string", "description": "A workspace from mito_workspaces: the device works on a copy of that folder as it is now on the main computer, uncommitted work included, and only fetches what changed. Left out, it is the workspace you are in, if any; \"none\" starts in an empty folder, from which only the agent's final message comes back." },
                "allow": allow,
                "args": { "type": "array", "items": { "type": "string" }, "description": "Extra CLI arguments for the agent, e.g. [\"--model\", \"sonnet\"] to use a cheaper model for a small task." }
            })) }
        },
        {
            "name": "mito_continue",
            "description": "Carry on from a finished agent job (or a session id from mito_sessions): it runs on the same device in the same workspace with the agent's session resumed, so it remembers what it did. Refused while a continuation of that session is queued or running.",
            "inputSchema": { "type": "object", "required": ["job_id", "prompt"], "properties": {
                "job_id": { "type": "string", "description": "The job to continue, or a session id." },
                "prompt": { "type": "string", "description": "What to do next." },
                "allow": allow,
                "timeout_secs": { "type": "integer" },
                "wait_secs": { "type": "integer", "description": "How long to wait for the result. Best left out: an agent then returns at once with when_done if you can be woken, and anything else waits up to 120 s." }
            } }
        },
        {
            "name": "mito_sessions",
            "description": "List the user's agent sessions, most recent first: title, agent, device, state, the job ids in order, a summary of how the latest job ended, and whether it can be continued with mito_continue.",
            "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer", "description": "Default 20." } } }
        },
        {
            "name": "mito_job",
            "description": "Get a job's state and output (optionally waiting for it to finish).",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": {
                "job_id": { "type": "string" },
                "wait_secs": { "type": "integer" },
                "tail_bytes": { "type": "integer", "description": "Return only the last N bytes of output (default 20000)." }
            } }
        },
        {
            "name": "mito_diff",
            "description": "Get what a finished job changed in its git workspace (jobs with a repo or workspace): a unified diff against the commit it was cloned at, covering edits, new and deleted files and its own commits. Review it before applying: with mito_apply for a workspace, or the user runs `mito apply <job_id>` in the repository.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": {
                "job_id": { "type": "string" },
                "max_bytes": { "type": "integer", "description": "Return at most this much of the patch (default 50000); the stat is always complete." }
            } }
        },
        {
            "name": "mito_apply",
            "description": "Put what a finished job changed into its workspace's folder on the main computer, all of it or nothing. Changes other jobs made in the meantime are merged; if the same lines changed it says so and touches nothing (then make the change by hand from mito_diff). This edits the user's real files: look at mito_diff and get their OK first, unless they already said to apply. In a workspace with auto on, changes go in by themselves and this isn't needed.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": {
                "job_id": { "type": "string" },
                "check": { "type": "boolean", "description": "Only say whether it would apply." }
            } }
        },
        {
            "name": "mito_workspaces",
            "description": "The user's workspaces: folders on the main computer, each with one or several projects, that jobs on any device can work on. With name, also what jobs changed in it and whether that was applied. A folder becomes one with `mito workspace init`.",
            "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } } }
        },
        {
            "name": "mito_jobs",
            "description": "List recent jobs, newest first.",
            "inputSchema": { "type": "object", "properties": {
                "state": { "type": "string", "enum": ["queued", "assigned", "running", "orphaned", "succeeded", "failed", "cancelled", "timed_out", "memory_exceeded"] },
                "limit": { "type": "integer" }
            } }
        },
        {
            "name": "mito_stats",
            "description": "Job statistics over a time window: counts by state, success rate, p50/p95 duration and queue wait, per device and per job kind, top failure reasons.",
            "inputSchema": { "type": "object", "properties": { "window": { "type": "string", "description": "e.g. 1h, 24h (default), 7d" } } }
        },
        {
            "name": "mito_cancel",
            "description": "Cancel a job and stop its processes.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": { "job_id": { "type": "string" } } }
        },
        {
            "name": "mito_pause",
            "description": "Freeze a running job in place on its device: its memory is kept, it uses no CPU and its timeout stops counting until mito_resume.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": { "job_id": { "type": "string" } } }
        },
        {
            "name": "mito_resume",
            "description": "Let a paused job carry on where it stopped.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": { "job_id": { "type": "string" } } }
        },
        {
            "name": "mito_schedule",
            "description": "Schedule a shell command or a coding agent to run later on a device, once or on a repeat. Give exactly one of cron, every, at, after. Limits for agents: 20 active schedules, repeats no faster than every 5 minutes and they expire after 30 days, and scheduled agents can nest schedules only 3 deep. For a self follow-up (\"check again in an hour\") use after with the same agent, device and repo.",
            "inputSchema": { "type": "object", "properties": with(json!({
                "name": { "type": "string" },
                "command": { "type": "string", "description": "Shell script to run (use this or agent+prompt)." },
                "agent": { "type": "string", "description": "Coding agent to run (claude, codex...); needs prompt." },
                "prompt": { "type": "string" },
                "repo": { "type": "string", "description": "Git URL to clone into the workspace." },
                "workspace": { "type": "string", "description": "A workspace from mito_workspaces: the device works on a copy of that folder as it is now on the main computer, uncommitted work included, and only fetches what changed." },
                "cron": { "type": "string", "description": "Five-field cron, e.g. \"0 9 * * 1-5\"." },
                "every": { "type": "string", "description": "Interval such as 30m, 6h, 1d (minimum 5m)." },
                "at": { "type": "string", "description": "One time: 2026-12-17T09:00 (in timezone) or RFC 3339." },
                "after": { "type": "string", "description": "One time, after a delay such as 20m or 2h." },
                "timezone": { "type": "string", "description": "IANA zone for cron and local times; default the coordinator's." },
                "if_unavailable": { "type": "string", "enum": ["skip", "wait", "catch_up"], "description": "When the device is off at fire time (default wait)." },
                "if_still_running": { "type": "string", "enum": ["skip", "queue", "allow"] },
                "only_when_charging": { "type": "boolean" },
                "min_battery": { "type": "number" }
            })) }
        },
        {
            "name": "mito_schedules",
            "description": "List schedules with their next run, state, target device and owner.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "mito_unschedule",
            "description": "Delete a schedule you created.",
            "inputSchema": { "type": "object", "required": ["schedule_id"], "properties": { "schedule_id": { "type": "string" } } }
        },
        {
            "name": "mito_schedule_pause",
            "description": "Pause a schedule you created; it stops firing until resumed.",
            "inputSchema": { "type": "object", "required": ["schedule_id"], "properties": { "schedule_id": { "type": "string" } } }
        },
        {
            "name": "mito_schedule_resume",
            "description": "Resume a paused schedule, or renew an expired one. Missed runs are not replayed.",
            "inputSchema": { "type": "object", "required": ["schedule_id"], "properties": { "schedule_id": { "type": "string" } } }
        },
        {
            "name": "mito_restart",
            "description": "Run a finished job again from the start (same run, same parent), optionally on another device. To pick up where an agent left off instead, use mito_continue.",
            "inputSchema": { "type": "object", "required": ["job_id"], "properties": {
                "job_id": { "type": "string" },
                "device": { "type": "string", "description": "Run it here instead." }
            } }
        },
        {
            "name": "mito_peers",
            "description": "The agents in this run: the orchestrator and every job, with its agent, device, state and task. Ids here are what mito_send takes.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "mito_send",
            "description": "Send a message to another agent in this run, on any device: a job id from mito_peers, \"parent\" (whoever started you), \"orchestrator\", or \"run\" for everyone. They read it with mito_inbox.",
            "inputSchema": { "type": "object", "required": ["to", "text"], "properties": {
                "to": { "type": "string" },
                "text": { "type": "string" }
            } }
        },
        {
            "name": "mito_inbox",
            "description": "Your unread messages from the other agents in this run. Set wait_secs to wait for one to arrive (at most 120), e.g. after asking your parent a question.",
            "inputSchema": { "type": "object", "properties": { "wait_secs": { "type": "integer" } } }
        },
        {
            "name": "mito_runs",
            "description": "Runs on this network: each orchestrator session and the jobs it started, whether its orchestrator is still there, job counts and unread messages. A run whose orchestrator stopped can be picked up with mito_adopt.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "mito_adopt",
            "description": "Take over a run, e.g. one whose orchestrator stopped: jobs you start join it, its agents' messages come to you, and you get every job's state and result so far.",
            "inputSchema": { "type": "object", "required": ["run"], "properties": { "run": { "type": "string", "description": "A run id from mito_runs." } } }
        }
    ])
}

fn s(args: &Value, k: &str) -> Option<String> {
    args.get(k).and_then(|v| v.as_str()).map(str::to_string)
}

fn n(args: &Value, k: &str) -> Option<u64> {
    args.get(k).and_then(|v| v.as_u64())
}

fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &s[start..])
}

/// Cancels a job this call submitted if the call is abandoned (the client sent
/// `notifications/cancelled`) before it could hand back the job id.
struct CancelOnDrop<'a> {
    client: &'a Client,
    id: Option<String>,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let client = self.client.clone();
            tokio::spawn(async move {
                let _ = client.cancel(&id).await;
            });
        }
    }
}

/// The job `mito_spawn_agent` submits for these arguments.
fn spawn_spec(args: &Value) -> Result<JobSpec> {
            let req = AgentRequest {
                agent: s(args, "agent").ok_or_else(|| anyhow::anyhow!("agent is required"))?,
                prompt: s(args, "prompt").ok_or_else(|| anyhow::anyhow!("prompt is required"))?,
                args: args
                    .get("args")
                    .and_then(|a| a.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                device: None,
                repo: s(args, "repo"),
                mem_mb: None,
                timeout_secs: None,
                env: Default::default(),
                unset_env: vec![],
            };
            let mut spec = req.into_spec();
            if let mito_proto::JobKind::Agent { agent, args: extra, .. } = &mut spec.kind {
                extra.extend(mito_proto::agents::allow_args(agent, &strings(args, "allow")).map_err(anyhow::Error::msg)?);
            }
            let default_mem = spec.resources.mem_mb;
            apply_placement(&mut spec, args)?;
            if n(args, "mem_mb").is_none() {
                spec.resources.mem_mb = default_mem;
            }
    Ok(spec)
}

fn strings(args: &Value, k: &str) -> Vec<String> {
    args.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// The agent on the other end can run a command in the background and is woken
/// when it ends: Claude Code with a person at it. One running as a job itself
/// ends with its turn, so it has to wait in the call.
fn wakes_on_background() -> bool {
    caller_job().is_none() && CLIENT_NAME.read().ok().is_some_and(|n| n.as_deref() == Some("claude-code"))
}

/// How a caller that can be woken hears that `id` finished.
fn when_done(id: &str) -> String {
    // Forward slashes: Claude Code's Bash on Windows is Git Bash.
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| "mito".into());
    format!("It is still going, and waiting here is not needed. Run this with your Bash tool and run_in_background: true, then carry on or end your turn; you are woken with the result when it finishes: \"{exe}\" wait {id}")
}

/// `mito wait <job>`: block until it is over, then its result.
pub async fn wait_command(client: &Client, id: &str) -> Result<i32> {
    let mut misses = 0;
    let job = loop {
        match client.job(id).await {
            Ok(j) if j.state.is_terminal() => break j,
            Ok(_) => misses = 0,
            // The main machine may be restarting; a job that doesn't exist fails at once.
            Err(e) => {
                misses += 1;
                if misses > 60 || e.to_string().contains("no such job") {
                    return Err(e);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    let ok = job.state == mito_proto::JobState::Succeeded;
    println!("{}", serde_json::to_string_pretty(&result(client, job, 0, 20_000).await?)?);
    Ok(if ok { 0 } else { 1 })
}

fn group_lock() -> &'static std::sync::RwLock<String> {
    static GROUP: std::sync::OnceLock<std::sync::RwLock<String>> = std::sync::OnceLock::new();
    GROUP.get_or_init(|| {
        // A cell without a run starts one named after itself, so its MCP
        // server and its `mito` commands share it.
        std::sync::RwLock::new(inherited_group().or_else(|| caller_job().map(|j| format!("run-{j}"))).unwrap_or_else(|| {
            let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "host".into());
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
            format!("mcp-{host}-{:04x}", (nanos ^ std::process::id().rotate_left(7)) as u16)
        }))
    })
}

/// Whether this session orchestrates its run (and so heartbeats it): it
/// started it or adopted it, rather than joining it as a cell.
static ORCHESTRATES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The run a cell joined: its `--cell` file's, or `MITO_GROUP`.
pub fn inherited_group() -> Option<String> {
    crate::client::cell()
        .and_then(|c| c.group.clone())
        .or_else(|| std::env::var("MITO_GROUP").ok())
        .filter(|g| !g.is_empty())
}

/// The run this `mito mcp` process belongs to: the orchestrator session its
/// jobs are grouped under (`JobSpec::group`).
pub fn session_group() -> String {
    group_lock().read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn orchestrates() -> bool {
    let _ = group_lock();
    inherited_group().is_none() || ORCHESTRATES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Take over `run`: new jobs join it, and this session reads its orchestrator's mail.
pub fn adopt(run: &str) {
    *group_lock().write().unwrap_or_else(|e| e.into_inner()) = run.to_string();
    ORCHESTRATES.store(true, std::sync::atomic::Ordering::Relaxed);
    // Say so now, so others see the run has an orchestrator again.
    BEAT_NOW.notify_one();
}

/// The job this process runs in, when an agent running under mito calls.
pub fn caller_job() -> Option<String> {
    crate::client::cell()
        .and_then(|c| c.job_id.clone())
        .or_else(|| std::env::var("MITO_JOB_ID").ok())
        .filter(|v| !v.is_empty())
}

/// Who this session reads mail as: its job, or the run's orchestrator.
fn reader() -> String {
    caller_job().unwrap_or_else(|| "orchestrator".into())
}

/// The agent on the other end, as it named itself in `initialize`.
static CLIENT_NAME: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);
/// Beat now rather than at the next tick (once the agent has named itself).
static BEAT_NOW: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Mark a job as belonging to this session, and as the child of the job whose
/// agent is calling (`MITO_JOB_ID`, set for jobs running under Mitochondria).
pub fn stamp(spec: &mut JobSpec) {
    spec.group = Some(session_group());
    spec.parent = caller_job();
}

/// Tell the coordinator this session is still there, every few seconds, for
/// as long as it orchestrates its run.
async fn heartbeat(client: Client) {
    loop {
        if orchestrates() {
            let hb = mito_proto::RunHeartbeat {
                agent: CLIENT_NAME.read().ok().and_then(|n| n.clone()),
                device: Some(std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "this computer".into())),
                job_id: caller_job(),
            };
            let path = format!("/api/runs/{}/heartbeat", crate::client::enc(&session_group()));
            if let Err(e) = client.post::<Value>(&path, &hb).await {
                let _ = e; // the coordinator may be restarting; the next beat tries again
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
            _ = BEAT_NOW.notified() => {}
        }
    }
}

/// Wait for a job this call just submitted and report it.
async fn submitted(client: &Client, job: Job, wait: u64, tail_bytes: usize) -> Result<Value> {
    let mut guard = CancelOnDrop { client, id: Some(job.id.clone()) };
    let r = result(client, job, wait, tail_bytes).await;
    guard.id = None;
    r
}

async fn result(client: &Client, job: Job, wait: u64, tail_bytes: usize) -> Result<Value> {
    let job = if wait > 0 { client.wait(&job.id, wait).await? } else { job };
    let output = client.output(&job.id).await.unwrap_or_default();
    let device = match &job.device_id {
        Some(id) => client.devices().await.ok().and_then(|ds| ds.into_iter().find(|d| &d.info.device_id == id)).map(|d| d.info.name).or(Some(id.clone())),
        None => None,
    };
    Ok(render(&job, device, &output, tail_bytes))
}

/// The job as MCP callers see it. A finished agent's output is its answer,
/// not the raw event stream.
fn render(job: &Job, device: Option<String>, output: &str, tail_bytes: usize) -> Value {
    let is_agent = matches!(job.spec.kind, mito_proto::JobKind::Agent { .. });
    let answer = if is_agent { agent_out::final_result(output) } else { None };
    let text = match &answer {
        Some(r) => tail(&r.text, tail_bytes),
        None if is_agent => tail(&agent_out::pretty_log(output), tail_bytes),
        None => tail(output, tail_bytes),
    };
    let mut v = json!({
        "job_id": job.id,
        "state": job.state,
        "device": device,
        "exit_code": job.exit_code,
        "error": job.error,
        "pending_reason": job.pending_reason,
        "peak_mem_mb": job.peak_mem_mb,
        "attempt": job.attempt,
        "output": text,
        "finished": job.state.is_terminal(),
        "changes": job.changes.as_ref().map(|c| c.to_string()),
    });
    if !job.state.is_terminal() && wakes_on_background() {
        v["when_done"] = json!(when_done(&job.id));
    }
    if let Some(r) = answer {
        v["cost_usd"] = json!(r.cost_usd);
        v["turns"] = json!(r.turns);
        v["agent_error"] = json!(r.is_error);
        if !r.denied.is_empty() {
            v["needs_permission"] = json!(r.denied);
        }
    } else if let Some(a) = &job.activity {
        v["doing"] = json!(a.now);
    }
    v
}

fn apply_placement(spec: &mut JobSpec, args: &Value) -> Result<()> {
    stamp(spec);
    spec.placement.device = s(args, "device");
    if let Some(p) = s(args, "platform") {
        spec.placement.platform = Some(Platform::parse(&p).ok_or_else(|| anyhow::anyhow!("unknown platform {p}"))?);
    }
    if args.get("linux_box").and_then(|v| v.as_bool()) == Some(true) {
        spec.backend = mito_proto::BackendKind::LinuxBox;
    }
    if let Some(name) = s(args, "workspace").filter(|n| n != "none") {
        if s(args, "repo").is_some() {
            anyhow::bail!("give repo or workspace, not both");
        }
        spec.workspace = mito_proto::WorkspaceSpec::named(&name);
    }
    if let Some(needs) = args.get("needs").and_then(|v| v.as_array()) {
        spec.placement.needs = needs.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    }
    if let Some(m) = n(args, "mem_mb") {
        spec.resources.mem_mb = m;
    }
    if let Some(t) = n(args, "timeout_secs") {
        spec.limits.timeout_secs = Some(t);
    }
    if let Some(r) = n(args, "restart_on_fail") {
        spec.restart_on_fail = u32::try_from(r).unwrap_or(u32::MAX);
    }
    Ok(())
}

fn schedule_json(sc: &mito_proto::schedule::Schedule) -> Value {
    json!({
        "schedule_id": sc.id,
        "name": sc.name,
        "kind": sc.kind,
        "expr": sc.expr,
        "timezone": sc.timezone,
        "state": sc.state,
        "next_run": sc.next_fire_ms.map(crate::schedule::fmt_time),
        "device": sc.spec.placement.device,
        "owner": sc.owner,
        "depth": sc.depth,
        "expires": sc.expires_ms.map(crate::schedule::fmt_time),
        "runs": sc.run_count,
        "waiting": sc.pending_reason,
    })
}

pub async fn call(client: &Client, name: &str, args: &Value) -> Result<Value> {
    let wait = n(args, "wait_secs").unwrap_or(120).min(MAX_WAIT_SECS);
    // An agent takes minutes: whoever can be woken gets the job back at once.
    let agent_wait = if n(args, "wait_secs").is_none() && wakes_on_background() { 0 } else { wait };
    let tail_bytes = n(args, "tail_bytes").unwrap_or(20_000) as usize;
    match name {
        "mito_stats" => client.get(&format!("/api/stats?window={}", crate::client::enc(&s(args, "window").unwrap_or_else(|| "24h".into())))).await,
        "mito_devices" => {
            let devices = client.devices().await?;
            Ok(json!(devices.iter().map(|d| json!({
                "name": d.info.name,
                "id": d.info.device_id,
                "online": d.online,
                "platform": d.info.platform,
                "kind": if d.info.platform == Platform::Android { "phone" } else { "computer" },
                "cpu_cores": d.resources.cpu_cores,
                "cpu_usage": d.resources.cpu_usage.round(),
                "mem_total_mb": d.resources.mem_total_mb,
                "mem_available_mb": d.resources.mem_available_mb,
                "schedulable_mb": d.schedulable_mb,
                "battery": d.resources.battery,
                "accepting": d.resources.accepting && !d.draining,
                "agents": d.info.agents.iter().map(|a| &a.kind).collect::<Vec<_>>(),
                "toolchains": d.info.toolchains.iter().map(|t| (t.name.clone(), json!(t.version))).collect::<serde_json::Map<_, _>>(),
                "linux_box": d.info.backends.contains(&mito_proto::BackendKind::LinuxBox),
                "running_jobs": d.running_jobs,
                "tags": d.info.tags,
            })).collect::<Vec<_>>()))
        }
        "mito_run" => {
            let command = s(args, "command").ok_or_else(|| anyhow::anyhow!("command is required"))?;
            let mut spec = JobSpec::shell(command);
            if let Some(url) = s(args, "repo") {
                spec.workspace = mito_proto::WorkspaceSpec::Git { url, rev: None };
            }
            apply_placement(&mut spec, args)?;
            let job = client.submit(&spec).await?;
            submitted(client, job, wait, tail_bytes).await
        }
        "mito_spawn_agent" => {
            let mut spec = spawn_spec(args)?;
            // An agent works where its orchestrator does, unless told otherwise.
            if s(args, "repo").is_none() && s(args, "workspace").is_none()
                && let Some(name) = crate::workspace_cmd::current(client).await
            {
                spec.workspace = mito_proto::WorkspaceSpec::named(&name);
            }
            let job = client.submit(&spec).await?;
            submitted(client, job, agent_wait, tail_bytes).await
        }
        "mito_continue" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let prompt = s(args, "prompt").ok_or_else(|| anyhow::anyhow!("prompt is required"))?;
            let job = client.continue_job(&id, &prompt, n(args, "timeout_secs"), &strings(args, "allow")).await?;
            submitted(client, job, agent_wait, tail_bytes).await
        }
        "mito_sessions" => {
            let limit = n(args, "limit").unwrap_or(20).min(500);
            let list: Vec<mito_proto::Session> = client.get(&format!("/api/sessions?limit={limit}")).await?;
            Ok(json!(list))
        }
        "mito_job" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let job = client.job(&id).await?;
            result(client, job, n(args, "wait_secs").unwrap_or(0).min(MAX_WAIT_SECS), tail_bytes).await
        }
        "mito_diff" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let ch = crate::changes_cmd::fetch(client, &id).await?;
            let patch = String::from_utf8_lossy(&crate::changes_cmd::patch_bytes(&ch)?).into_owned();
            let max = n(args, "max_bytes").unwrap_or(50_000) as usize;
            let cut = patch.len() > max;
            let mut end = max.min(patch.len());
            while !patch.is_char_boundary(end) {
                end -= 1;
            }
            Ok(json!({
                "job_id": id,
                "summary": ch.summary.to_string(),
                "base_commit": ch.base,
                "stat": ch.stat,
                "patch": &patch[..end],
                "patch_truncated": cut,
                "too_large_to_keep": ch.summary.too_large,
            }))
        }
        "mito_apply" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            crate::changes_cmd::into_workspace(client, &id, args.get("check").and_then(|v| v.as_bool()) == Some(true)).await
        }
        "mito_workspaces" => {
            let list: Value = client.get("/api/workspaces").await?;
            let changes: Value = match s(args, "name") {
                Some(n) => client.get(&format!("/api/workspaces/{}/changes", crate::client::enc(&n))).await?,
                None => Value::Null,
            };
            Ok(json!({ "workspaces": list, "you_are_in": crate::workspace_cmd::current(client).await, "changes": changes }))
        }
        "mito_jobs" => {
            let jobs = client.jobs(s(args, "state").as_deref(), n(args, "limit").unwrap_or(20) as usize).await?;
            Ok(json!(jobs.iter().map(|j| json!({
                "job_id": j.id,
                "what": j.spec.kind.summary(),
                "state": j.state,
                "device": j.device_id,
                "exit_code": j.exit_code,
                "pending_reason": j.pending_reason,
            })).collect::<Vec<_>>()))
        }
        "mito_cancel" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let job = client.cancel(&id).await?;
            Ok(json!({ "job_id": job.id, "state": job.state }))
        }
        "mito_restart" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let job: Job = client.post(&format!("/api/jobs/{}/restart", crate::client::enc(&id)), &json!({ "device": s(args, "device") })).await?;
            Ok(json!({ "job_id": job.id, "state": job.state, "restarted_from": id }))
        }
        "mito_peers" => client.get(&format!("/api/runs/{}/peers", crate::client::enc(&session_group()))).await,
        "mito_send" => {
            let to = s(args, "to").ok_or_else(|| anyhow::anyhow!("to is required"))?;
            let text = s(args, "text").ok_or_else(|| anyhow::anyhow!("text is required"))?;
            let m: mito_proto::Message = client.post(&format!("/api/runs/{}/messages", crate::client::enc(&session_group())), &json!({ "to": to, "text": text })).await?;
            Ok(json!({ "sent": m.id, "to": m.to }))
        }
        "mito_inbox" => {
            let wait = n(args, "wait_secs").unwrap_or(0).min(120);
            let path = format!("/api/runs/{}/inbox?as={}&wait={wait}", crate::client::enc(&session_group()), crate::client::enc(&reader()));
            let msgs: Vec<mito_proto::Message> = client.get_waiting(&path, wait).await?;
            Ok(json!(msgs.iter().map(|m| json!({ "from": m.from, "to": m.to, "text": m.text, "sent_ms": m.sent_ms })).collect::<Vec<_>>()))
        }
        "mito_runs" => {
            let runs: Vec<mito_proto::RunView> = client.get("/api/runs").await?;
            let me = session_group();
            Ok(json!(runs.iter().map(|r| json!({
                "run": r.id,
                "this_session": r.id == me,
                "orchestrator": if r.alive { "running" } else { "stopped" },
                "agent": r.agent,
                "device": r.device,
                "queued": r.queued,
                "running": r.running,
                "succeeded": r.succeeded,
                "failed": r.failed,
                "cancelled": r.cancelled,
                "unread": r.unread,
            })).collect::<Vec<_>>()))
        }
        "mito_adopt" => {
            let run = s(args, "run").ok_or_else(|| anyhow::anyhow!("run is required"))?;
            let view: mito_proto::RunView = client.get(&format!("/api/runs/{}", crate::client::enc(&run))).await?;
            if view.alive && view.id != session_group() {
                anyhow::bail!("run {run}'s orchestrator is still running ({}); adopt a run whose orchestrator stopped", view.agent.as_deref().unwrap_or("an agent"));
            }
            adopt(&run);
            let mut jobs = Vec::new();
            for id in &view.jobs {
                let j = client.job(id).await?;
                jobs.push(json!({
                    "job_id": j.id,
                    "state": j.state,
                    "device": j.device_id,
                    "parent": j.spec.parent,
                    "task": j.spec.kind.summary().chars().take(200).collect::<String>(),
                    "result": j.summary.as_ref().map(|s| s.text.clone()),
                    "error": j.error,
                    "changes": j.changes,
                }));
            }
            let path = format!("/api/runs/{}/inbox?as=orchestrator", crate::client::enc(&run));
            let mail: Vec<mito_proto::Message> = client.get(&path).await?;
            Ok(json!({
                "adopted": run,
                "jobs": jobs,
                "unread_messages": mail.iter().map(|m| json!({ "from": m.from, "text": m.text })).collect::<Vec<_>>(),
                "next": "Jobs you start now join this run. Collect finished results with mito_job / mito_diff, restart failed ones with mito_restart, and answer the agents' messages with mito_send.",
            }))
        }
        "mito_pause" | "mito_resume" => {
            let id = s(args, "job_id").ok_or_else(|| anyhow::anyhow!("job_id is required"))?;
            let job = client.set_paused(&id, name == "mito_pause").await?;
            Ok(json!({ "job_id": job.id, "state": job.state, "note": "the state changes once the device confirms" }))
        }
        "mito_schedule" => {
            let mut spec = match (s(args, "command"), s(args, "agent")) {
                (Some(cmd), None) => JobSpec::shell(cmd),
                (None, Some(agent)) => {
                    let req = AgentRequest {
                        agent,
                        prompt: s(args, "prompt").ok_or_else(|| anyhow::anyhow!("prompt is required with agent"))?,
                        args: vec![],
                        device: None,
                        repo: None,
                        mem_mb: None,
                        timeout_secs: None,
                        env: Default::default(),
                        unset_env: vec![],
                    };
                    req.into_spec()
                }
                _ => anyhow::bail!("give either command, or agent with prompt"),
            };
            let default_mem = spec.resources.mem_mb;
            apply_placement(&mut spec, args)?;
            if n(args, "mem_mb").is_none() {
                spec.resources.mem_mb = default_mem;
            }
            if let Some(url) = s(args, "repo") {
                spec.workspace = mito_proto::WorkspaceSpec::Git { url, rev: None };
            }
            let timing = crate::schedule::Timing { cron: s(args, "cron"), every: s(args, "every"), at: s(args, "at"), after: s(args, "after"), tz: s(args, "timezone") };
            let opts = crate::schedule::Opts {
                name: s(args, "name"),
                if_unavailable: s(args, "if_unavailable"),
                if_running: s(args, "if_still_running"),
                only_when_charging: args.get("only_when_charging").and_then(|v| v.as_bool()) == Some(true),
                min_battery: args.get("min_battery").and_then(|v| v.as_f64()).map(|v| v as f32),
                ..Default::default()
            };
            // The server enforces the guard rails for anything marked "mcp".
            let req = crate::schedule::build(spec, &timing, &opts, "mcp")?;
            let sc: mito_proto::schedule::Schedule = client.post("/api/schedules", &req).await?;
            Ok(schedule_json(&sc))
        }
        "mito_schedules" => {
            let list: Vec<mito_proto::schedule::Schedule> = client.get("/api/schedules").await?;
            Ok(json!(list.iter().map(schedule_json).collect::<Vec<_>>()))
        }
        "mito_unschedule" => {
            let id = s(args, "schedule_id").ok_or_else(|| anyhow::anyhow!("schedule_id is required"))?;
            client.delete::<Value>(&format!("/api/schedules/{}", crate::client::enc(&id))).await
        }
        "mito_schedule_pause" | "mito_schedule_resume" => {
            let id = s(args, "schedule_id").ok_or_else(|| anyhow::anyhow!("schedule_id is required"))?;
            let verb = if name == "mito_schedule_pause" { "pause" } else { "resume" };
            let sc: mito_proto::schedule::Schedule = client.post(&format!("/api/schedules/{}/{verb}", crate::client::enc(&id)), &json!({})).await?;
            Ok(schedule_json(&sc))
        }
        other => anyhow::bail!("unknown tool {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_offers_only_known_toolchains() {
        let tools = tools().to_string();
        assert!(tools.contains(r#""enum":["node","bun","deno""#), "{tools}");
    }

    #[test]
    fn tail_respects_char_boundaries() {
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("abcdef", 3), "…def");
        assert_eq!(tail("ééé", 3), "…é");
    }

    #[test]
    fn mcp_jobs_carry_the_session_group() {
        // One test owns MITO_JOB_ID so parallel tests cannot race on it.
        unsafe { std::env::remove_var("MITO_JOB_ID") };
        let args = json!({ "agent": "claude", "prompt": "hi" });
        let spec = spawn_spec(&args).unwrap();
        assert_eq!(spec.group, Some(session_group()));
        assert!(session_group().starts_with("mcp-"));
        assert_eq!(spec.parent, None);
        unsafe { std::env::set_var("MITO_JOB_ID", "abc") };
        let spec = spawn_spec(&args).unwrap();
        unsafe { std::env::remove_var("MITO_JOB_ID") };
        assert_eq!(spec.parent.as_deref(), Some("abc"));
    }

    #[test]
    fn mcp_agent_result_is_the_answer() {
        let spec = spawn_spec(&json!({ "agent": "claude", "prompt": "hi" })).unwrap();
        let job = Job {
            id: "j".into(),
            spec,
            state: mito_proto::JobState::Succeeded,
            device_id: None,
            attempt: 1,
            created_ms: 0,
            started_ms: None,
            finished_ms: None,
            exit_code: Some(0),
            error: None,
            peak_mem_mb: None,
            pending_reason: None,
            changes: None,
            activity: None,
            agent_session: None,
            summary: None,
            restarts: 0,
            mem_now_mb: None,
        };
        let v = render(&job, None, agent_out::FIXTURE, 10_000);
        assert_eq!(v["output"], "Created HELLO.md and updated README.");
        assert_eq!(v["cost_usd"], 0.0412);
        // A plain-text log passes through untouched.
        let v = render(&job, None, "just text\n", 10_000);
        assert_eq!(v["output"], "just text");
        assert!(v.get("cost_usd").is_none());
    }

    #[tokio::test]
    async fn sessions_and_continue_tools_talk_to_the_coordinator() {
        let (c, url) = mito_coordinator::spawn_local(mito_coordinator::Config { admin_token: Some("tok".into()), ..Default::default() }).await.unwrap();
        let client = Client::new(&crate::client::Profile { url, token: "tok".into(), ..Default::default() });
        let job = c.submit(JobSpec::new(mito_proto::JobKind::Agent { agent: "claude".into(), prompt: "tidy up".into(), args: vec![] })).unwrap();

        let list = call(&client, "mito_sessions", &json!({})).await.unwrap();
        assert_eq!(list[0]["id"], job.id.as_str());
        assert_eq!(list[0]["title"], "tidy up");
        assert_eq!(list[0]["resumable"], false);

        // Not finished yet: the coordinator's reason comes back as the error.
        let err = call(&client, "mito_continue", &json!({ "job_id": job.id, "prompt": "more", "wait_secs": 0 })).await.unwrap_err();
        assert!(format!("{err:#}").contains("still queued"), "{err:#}");
        let err = call(&client, "mito_continue", &json!({ "job_id": job.id })).await.unwrap_err();
        assert!(err.to_string().contains("prompt is required"));
    }

    #[tokio::test]
    async fn lists_tools_and_ignores_notifications() {
        let client = Client::new(&crate::client::Profile { url: "http://127.0.0.1:1".into(), token: "t".into(), ..Default::default() });
        assert!(handle(&client, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await.is_none());
        let r = handle(&client, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await.unwrap();
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"mito_spawn_agent") && names.contains(&"mito_devices"));
        assert!(names.contains(&"mito_continue") && names.contains(&"mito_sessions"));
        let r = handle(&client, r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#).await.unwrap();
        assert_eq!(r["error"]["code"], -32601);
        // Batches and other non-objects get an answer instead of silence.
        let r = handle(&client, r#"[{"jsonrpc":"2.0","id":4,"method":"ping"}]"#).await.unwrap();
        assert_eq!(r["error"]["code"], -32600);
        let r = handle(&client, "42").await.unwrap();
        assert_eq!(r["error"]["code"], -32600);
        let r = handle(&client, "{not json").await.unwrap();
        assert_eq!(r["error"]["code"], -32700);
        // Tool errors are reported in-band, not as protocol errors.
        let r = handle(&client, r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"mito_devices"}}"#).await.unwrap();
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn a_grant_reaches_the_agent_and_a_refusal_is_reported() {
        let spec = spawn_spec(&json!({ "agent": "claude", "prompt": "x", "allow": ["Bash(npm test *)"] })).unwrap();
        let mito_proto::JobKind::Agent { args, .. } = &spec.kind else { panic!() };
        assert_eq!(args, &["--allowedTools=Edit(./**),mcp__mito,Bash(npm test *)"]);
        assert!(spawn_spec(&json!({ "agent": "codex", "prompt": "x", "allow": ["Bash"] })).is_err());

        let mut job: Job = serde_json::from_value(json!({ "id": "j1", "spec": spec, "state": "succeeded", "attempt": 1, "created_ms": 0 })).unwrap();
        let log = r#"{"result":"Blocked.","num_turns":2,"permission_denials":[{"tool_name":"Bash","tool_input":{"command":"npm install"}}],"type":"result"}"#;
        let v = render(&job, None, log, 1000);
        assert_eq!(v["output"], "Blocked.");
        assert_eq!(v["needs_permission"], json!(["Bash: npm install"]));
        job.state = mito_proto::JobState::Running;
        assert!(when_done(&job.id).ends_with("\" wait j1"));
    }
}
