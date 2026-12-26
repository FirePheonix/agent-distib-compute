<div align="center">

<a href="docs/readme/mitochondria-ident.mp4"><img src="docs/readme/ident.webp" alt="Mitochondria: run your coding agents on the devices you already own" width="100%"></a>

<sub>🔊 <a href="docs/readme/mitochondria-ident.mp4">Watch it with sound</a></sub>

# Mitochondria

**The powerhouse of your machines.**

Your laptop has work to do. Let your other machines run the Claude Code, Codex, Gemini and OpenCode agents.<br>
Laptops, desktops, MacBooks and Android phones become one network for your agents and commands.

[![Latest release](https://img.shields.io/github/v/release/FirePheonix/Mitochondria?style=flat-square&label=release&color=f0642a)](https://github.com/FirePheonix/Mitochondria/releases/latest)
[![Stars](https://img.shields.io/github/stars/FirePheonix/Mitochondria?style=flat-square&color=e3a008)](https://github.com/FirePheonix/Mitochondria/stargazers)
[![CI](https://img.shields.io/github/actions/workflow/status/FirePheonix/Mitochondria/ci.yml?branch=main&style=flat-square&label=ci)](https://github.com/FirePheonix/Mitochondria/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-3b82f6?style=flat-square)](LICENSE)
![Platforms](https://img.shields.io/badge/runs_on-Windows_·_Linux_·_macOS_·_Android-111?style=flat-square)

[**Download**](#-download) · [**Website**](https://getmitochondria.vercel.app/) · [**Quick start**](#-up-and-running-in-three-steps) · [**How it works**](#-how-it-works) · [**Docs**](docs/)

**Free and open source.** No account, no server of ours in the middle: your code and your logins stay on your devices.

</div>

<br>

<p align="center">
  <img src="weft-landing/public/app/home.webp" alt="The Mitochondria desktop app's Home page: devices online, free memory, a composer to hand a task to Claude Code, and recent sessions" width="100%">
</p>

## ✦ Why

Five Claude Code sessions on one laptop and it starts to swap. Meanwhile the desktop under your desk and the phone in your pocket sit idle.

Mitochondria puts a small Rust worker on each device. When you, or an agent, start a job, a coordinator places it on **the device with the most room left after placing it**. It streams the output back live and moves the job elsewhere if its machine disappears. Your orchestrating agent stays on your laptop; its sub-agents run wherever there's space, and their changes come home as patches.

<table>
<tr>
<td width="33%" valign="top">

**🧠 Most room wins**<br>
Each job lands where the most headroom is left, so no machine gets squeezed while others sit idle.

</td>
<td width="33%" valign="top">

**📡 Live, from anywhere**<br>
Transcripts, logs and terminals stream to the desktop app, the web dashboard and your phone as they're written.

</td>
<td width="33%" valign="top">

**🔁 Devices drop, work doesn't**<br>
A device gone for 30 seconds has its jobs re-queued elsewhere. If the main machine goes, a standby takes over.

</td>
</tr>
<tr>
<td valign="top">

**🤝 Agents that talk**<br>
Agents in one run message each other across devices: a Codex agent on the MacBook can ask the Claude agent on the desktop.

</td>
<td valign="top">

**🧩 Patches, not chaos**<br>
Every agent works on its own copy. You get one patch per agent, and `mito apply` brings it into your tree.

</td>
<td valign="top">

**📱 Your phone pitches in**<br>
The Android app shares the phone's memory, with a battery floor you choose and an Ubuntu box for real tools.

</td>
</tr>
</table>

> [!NOTE]
> Mitochondria does **not** pool RAM. No system can make 16 GB here and 8 GB there into one 24 GB address space. Every job is an independent process on exactly one device; Mitochondria spreads those processes so they each get real memory.

## ⬇ Download

Get the newest build from [**Releases**](https://github.com/FirePheonix/Mitochondria/releases/latest).

| | Device | What to get |
|:-:|---|---|
| 🪟 | **Windows** | Desktop app: `Mitochondria-*-win-x64.exe` |
| 🐧 | **Linux** | Desktop app: `Mitochondria-*-linux-x86_64.AppImage` or `.deb` |
| 🍎 | **macOS** (Apple Silicon) | Desktop app: `Mitochondria-*-mac-arm64.dmg`. Not in v0.1.6, so build it from source for now |
| 🤖 | **Android** | App: [`mito-android.apk`](https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-android.apk) · Termux: [`mito-android-arm64.tar.gz`](https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-android-arm64.tar.gz) |
| ⌨️ | **Command line** | [Linux](https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-linux-x86_64.tar.gz) · [Windows](https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-windows-x86_64.zip) · [macOS](https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-macos-arm64.tar.gz) |

> [!TIP]
> The installers aren't code-signed yet, so Windows SmartScreen and macOS Gatekeeper warn the first time you open them.

## 🚀 Up and running in three steps

**1. Start a network.** On your main computer, open the desktop app and choose **Start a network here**.

**2. Add your devices.** On every other computer choose **Join a network**, with the 6-digit code from **Add a device**. On your phone, install the APK and open it: enter the address and code, then pick what it gets (Ubuntu, Claude Code, Codex, Gemini CLI, OpenCode) and it sets itself up.

**3. Hand your agents the keys.** Give every coding agent on this computer the mito tools, then restart them:

```sh
mito mcp install      # Claude Code, Codex, Gemini CLI and OpenCode, whichever are installed
```

Now ask Claude Code something like *"use mito to write a README for each crate, one agent per crate, on my other machines"* and watch the work spread out.

## 🗺 A look around

<table>
<tr>
<td width="50%"><img src="weft-landing/public/app/loom.webp" alt="Loom: every agent on every device, as it works"><br><sub><b>Loom.</b> Every agent and the sub-agents it spawns, on every device, with each one's transcript live.</sub></td>
<td width="50%"><img src="weft-landing/public/app/grid.webp" alt="Terminals in grid view on three devices"><br><sub><b>Terminals.</b> A real terminal for any agent, on any device. Watch it, type into it, or <code>mito attach</code> from your shell.</sub></td>
</tr>
<tr>
<td><img src="weft-landing/public/app/jobs.webp" alt="Jobs grouped by state with the device each landed on"><br><sub><b>Jobs.</b> Running, queued and finished work, the device each job landed on, and why anything is waiting.</sub></td>
<td><img src="weft-landing/public/app/devices.webp" alt="Devices with free memory and where memory goes"><br><sub><b>Devices.</b> Free memory on each machine, and you decide how much of it Mitochondria may use.</sub></td>
</tr>
</table>

## ⚙ How it works

```mermaid
flowchart LR
    you["You<br/>desktop app · CLI · phone"] --> C
    agents["Your agents<br/>Claude Code · Codex · Gemini · OpenCode<br/>through MCP"] --> C
    C{{"Coordinator<br/>scheduler · job store · live events · pairing"}}
    C <-->|WebSocket| W1["desktop<br/>Linux"]
    C <-->|WebSocket| W2["laptop<br/>Windows"]
    C <-->|WebSocket| W3["macbook<br/>macOS"]
    C <-->|WebSocket| W4["pixel-8<br/>Android"]
```

1. **Pairs.** Every device joins with a 6-digit code and reports its memory, CPU, battery and installed agents.
2. **Plans.** Claude Code on your laptop asks Mitochondria what's free, then hands out the work.
3. **Places.** Each job lands on the device with the most room after placing it, never on one that's squeezed.
4. **Streams.** Transcripts and output stream back live. Open any agent's terminal and type into it.
5. **Returns.** Each agent worked on its own copy. You get one patch per agent and apply it where you are.

<details>
<summary><b>How placement decides</b></summary>

<br>

A job asks for `resources.mem_mb` (default 256; 768 for Claude Code). For each eligible device, the scheduler computes the room it has as the smaller of:

- **committed**: total RAM, minus what the device keeps for itself (`reserve_mb`: 1/8 of RAM, and at least 768 MB on phones), minus every reservation already placed there;
- **live**: what the OS reports as available right now, minus a floor of 768 MB, minus jobs placed in the last 15 s whose memory has not shown up yet.

When the device's owner picks an amount to share, the device keeps only a 768 MB floor and gives the rest it has free.

The job goes to the device with the **most headroom left after placing it** (worst fit). This spreads load instead of packing one machine. Near-ties go to the less busy CPU, then to the device running fewer jobs. A device is skipped if it is offline, draining, at its job limit, out of CPU, missing the needed agent, platform, tag or backend, or not accepting work (for example a phone below its battery threshold). A job that can't be placed stays queued with a plain-language reason:

```
waiting for 2000 MB of free memory (most room: 1848 MB on sim-laptop)
needs 9000 MB but the largest device has 7168 MB usable
phone is not accepting work (battery 14% below 20%)
```

</details>

<details>
<summary><b>When things go wrong</b></summary>

<br>

| Event | What happens |
|---|---|
| Worker loses its connection | Its jobs keep running. Output and results queue in an outbox (capped; results are never dropped). The worker reconnects with backoff and re-attaches its jobs. |
| Device gone longer than the grace period (default 30 s) | Its jobs are re-queued elsewhere (attempt 2, 3… up to `max_retries`). When it returns it is told to kill its stale copies. |
| Worker process killed | Its job processes die with it (Job Object on Windows, `PDEATHSIG` on Linux/Android), so nothing runs unowned. |
| Coordinator restarts | Jobs and history are in SQLite; running jobs wait for their workers to reconnect and are re-attached. |
| Worker silent but connected (phone asleep) | Treated as disconnected after 15 s without telemetry. |
| Job over its memory limit / timeout | The whole process tree is killed. State `memory_exceeded` / `timed_out`, with peak memory recorded. |
| Job fails and has `restart_on_fail` left | It is queued again, preferring a device it hasn't failed on; `restarts` counts the tries. |
| The agent orchestrating a run stops | Its jobs keep running and their messages wait. Another session sees the run as stopped in `mito_runs` and can `mito_adopt` it. |
| The main machine (coordinator) goes away | Its standby takes over after 20 s from a copy at most a few seconds old, and workers and clients move to it. |

**The standby.** The coordinator runs on one machine, usually the laptop. Choose a second device that runs the desktop app as its standby with `mito standby desktop` (or **Make standby** on the device in the desktop app; `mito standby` shows it, `mito standby --off` removes it).

The standby pulls a copy of the coordinator's database every 5 seconds (finished jobs' logs left out), using a token that can do nothing but that. If the main machine stops answering for 20 seconds (closed lid, crash, lost network), the standby serves its latest copy as the coordinator. Workers reconnect to it with their running jobs, and jobs, runs, messages and schedules carry on there. When the main machine is back and the standby has anything worth taking back, the main machine takes the standby's copy, restarts from it, and tells the standby to step down.

Limits: there is one standby. In a network split both machines serve until they can talk again, and then the main machine keeps whichever copy has more; work recorded only on the other is lost. A job submitted in the last few seconds before the main machine went away may be lost, and one that started then runs again from the beginning.

</details>

## 🤖 Agents, everywhere

Workers detect `claude`, `codex`, `opencode`, `gemini` and `aider` and advertise them; an agent job only goes to a device that has that agent. Each agent runs non-interactively with its own conventions (`claude -p`, `codex exec`, `opencode run`, and so on; see [`agents.rs`](crates/mito-proto/src/agents.rs)). Any other CLI works too: `mito-worker --agent mytool=/path/to/mytool`. Agents use each device's own login and config.

Agents don't run inside mito; they **call** it. After `mito mcp install`, an agent has these tools:

| | Tools |
|---|---|
| **See** | `mito_devices` (free memory, battery, installed agents) · `mito_jobs` · `mito_job` · `mito_diff` |
| **Start** | `mito_run` · `mito_spawn_agent` · `mito_continue` · `mito_restart` |
| **Steer** | `mito_cancel` · `mito_pause` · `mito_resume` |
| **Talk** | `mito_peers` · `mito_send` · `mito_inbox` · `mito_runs` · `mito_adopt` |
| **Schedule** | `mito_schedule` · `mito_schedules` · `mito_unschedule` · `mito_schedule_pause` · `mito_schedule_resume` |

<details>
<summary><b>Runs: agents that talk to each other, on any device</b></summary>

<br>

Every `mito mcp` session is the orchestrator of a **run**: the jobs it starts belong to it. An agent job it starts runs as a **cell** of that run. The worker gives the job a token of its own (gone when the job ends), wires the mito tools into the agent, and adds a brief: where it runs and for whom, that its final message is its result, that its changes go home as a patch, and how to reach the others. A cell can start cells of its own; they join the same run as its children.

| Tool | CLI | What it does |
|---|---|---|
| `mito_peers` | `mito peers` | The orchestrator and every job, with agent, device, state and task |
| `mito_send` | `mito send <to> <text>` | A message to a job id, `parent`, `orchestrator`, or `run` (everyone) |
| `mito_inbox` | `mito inbox [--wait N]` | Unread messages; can wait up to 120 s for one |
| `mito_runs` | `mito runs` | Every run, whether its orchestrator is still there, job counts, unread mail |
| `mito_adopt` | | Take over a run whose orchestrator stopped |

The orchestrator beats every 10 seconds while its session is open; it counts as stopped 30 s after its last beat. If the session on your laptop stops, open any agent with mito, ask it to look at `mito_runs`, and `mito_adopt` the run: it gets every job's state, result and changes so far, and the messages waiting for the orchestrator. People can read along with `mito inbox --all` and answer with `mito send`.

</details>

<details>
<summary><b>Where <code>mito mcp install</code> writes</b></summary>

<br>

```sh
mito mcp install                  # every installed agent
mito mcp install --agent codex    # just one
mito mcp install --dry-run        # say what would change
```

Claude Code gets it through `claude mcp add` (user scope); Codex in `~/.codex/config.toml`; Gemini CLI in `~/.gemini/settings.json`; OpenCode in its config. Every other setting stays as it was, and running it again changes nothing that is already right. The computer also needs to be logged in to the network (`mito pair` or `mito login`). By hand, for any MCP client, the server is `mito mcp` on stdio.

</details>

## 📁 Workspaces

Make a folder with your projects a workspace once, and every device can work on it. Each keeps its own copy and only fetches what changed, uncommitted work included; what an agent changes comes back as a diff you apply to the folder.

```bash
mito workspace init ~/projects                              # writes MITO.md, which every agent reads first
mito agent claude "fix the login page" -w projects -d phone
mito workspace changes && mito apply <job id>
```

More: [docs/workspaces.md](docs/workspaces.md).

## ⌨ The command line

```sh
mito run "cargo test --release"                       # a shell command, placed automatically
mito run --mem 4096 --timeout 1800 -- make -j8        # reserve 4 GB, kill after 30 min
mito run --platform android "uname -a"                # only on a phone
mito run --repo https://github.com/you/app.git --max-mem 2048 "npm ci && npm test"

mito agent claude "fix the flaky test in src/net.rs" --repo https://github.com/you/app.git
mito agent codex "add a --json flag to the CLI" --device desktop --detach

mito jobs                  # everything, by state
mito logs <id> -f          # follow the output
mito diff <id>             # what it changed
mito apply <id>            # bring the changes into this repo
mito cancel <id>
mito drain laptop          # finish running jobs, take no new ones
mito pair-code             # a code for a new device or the phone app
```

Every job gets a fresh workspace (or a fresh clone of `--repo`), its own environment (`MITO_JOB_ID`, `MITO_WORKSPACE`), and runs as an independent process tree that is killed as a unit on cancel, timeout or memory limit. Restart a finished job with `mito restart <id> [--device other]`, or let the coordinator do it on failure with `mito run --restart-on-fail 2 …`.

<details>
<summary><b>Getting the changes back</b></summary>

<br>

When a job runs in a cloned repository (`--repo`), the worker records what it changed (edits, new and deleted files, and anything the agent committed) as one patch against the commit it was cloned from. Files the repository's `.gitignore` excludes are left out. The job's log ends with a line like `changes: 3 files changed, +40 -7`.

```sh
mito diff <id>            # the patch
mito diff <id> --stat     # just the files
mito apply <id>           # apply it to the repository you're in (3-way merge if it doesn't apply cleanly)
mito apply <id> --check   # would it apply?
```

An agent job that exits 0 having changed nothing gets a note in its log, because a headless agent denied permission to edit usually still reports success. The worker computes the diff with its own private git repository outside the workspace, so a job can't make git run commands on the host through its `.git/config`. Patches over 4 MB are summarised but not kept.

</details>

<details>
<summary><b>Scheduled jobs</b></summary>

<br>

The coordinator can start a job later, once or on a repeat. Schedules live in its database, so they survive restarts, and a restart never replays a backlog of missed runs.

```sh
mito schedule add --cron "0 2 * * *" --device desktop -- cargo test     # nightly
mito schedule agent --every 6h --device laptop --repo https://github.com/me/app claude "triage new issues"
mito schedule add --in 20m -- ./check-deploy.sh                          # once, soon
mito schedule add --at 2026-12-17T09:00 --tz Asia/Kolkata -- ./report.sh
mito schedule list
mito schedule pause|resume|run-now|rm <id>
mito schedule runs <id>                                                  # started / skipped / missed
```

Useful flags: `--if-unavailable skip|wait|catch-up`, `--if-running skip|queue|allow`, `--only-when-charging`, `--min-battery 50`, `--jitter 300`. Agents schedule through MCP too, within limits: 20 active schedules per token, repeats no faster than every 5 minutes, repeats expire after 30 days. See [docs/scheduling.md](docs/scheduling.md).

</details>

<details>
<summary><b>Monitoring</b></summary>

<br>

The coordinator keeps an hour of 10-second (and a day of 1-minute) history per device, computes job statistics, serves Prometheus metrics and can send alerts to ntfy, Discord, Slack or any webhook.

```sh
mito stats --window 24h          # success rate, p50/p95, failures
mito history laptop              # CPU / memory sparklines
mito alerts add-webhook https://ntfy.sh/my-topic --kind ntfy
curl -H "Authorization: Bearer $TOKEN" http://coordinator:7070/api/metrics
```

See [docs/monitoring.md](docs/monitoring.md).

</details>

## 📱 Devices and phones

| | |
|---|---|
| **Same Wi-Fi** | The coordinator broadcasts a beacon on UDP 47070, so a new device finds it with just the code. |
| **Different networks** | Put [Tailscale](https://tailscale.com) on each device and use the coordinator's Tailscale address. WireGuard then encrypts everything between them. |
| **Android app** | Install the APK, pair it, and turn on **Share this phone**. The worker runs as a foreground service and stops taking new jobs below the battery level you pick. |
| **Linux box** | Under **This phone**, **Install the Linux box** unpacks Ubuntu 24.04 inside the app (about 30 MB, hash-checked), so jobs get `apt`, `npm`, `python` and `git` with no Termux. **This phone → Agents** installs Claude Code, Codex, Gemini CLI or OpenCode into it, so agent jobs can land on the phone too. [More](docs/linux-box.md) |
| **Termux** | In the desktop app, **Add a device → Android phone** gives you one command to paste into Termux. |
| **Background service** | [systemd](packaging/systemd/mito-worker.service) on Linux, [launchd](packaging/launchd/dev.mito.worker.plist) on macOS, [a Scheduled Task](packaging/windows/install-worker.ps1) on Windows. |

<details>
<summary><b>The Termux route, step by step</b></summary>

<br>

Install Termux (and optionally Termux:API and Termux:Boot) from F-Droid. The command from **Add a device → Android phone** looks like this:

```sh
pkg install -y curl && curl -fsSL https://github.com/FirePheonix/Mitochondria/releases/latest/download/mito-android-arm64.tar.gz | tar xz \
  && cd mito-android-arm64 && bash packaging/termux/install.sh --binary ./mito-worker --coordinator 192.168.1.20:7070 --pair 123456
```

Leave out `--binary ./mito-worker` to build the worker on the phone instead. The installer pairs the worker, starts it under `termux-wake-lock` and registers it with Termux:Boot. The worker stops taking new work below `--min-battery` unless charging (the installer sets 30%); `--only-charging` is stricter. Set Termux's battery usage to *Unrestricted*, or Android may still kill it.

</details>

## 🔒 Security

> [!IMPORTANT]
> Jobs run **as the user who started the worker**, with that user's agent logins. Pairing a device means trusting anyone holding a token for your network with that account. Only pair devices you own.

- Everything except `/api/health`, `/api/pair` and the dashboard's static files needs a bearer token: the admin token, or one minted from a one-time, 10-minute pairing code.
- The worker protocol is plain WebSocket. On a trusted home LAN that's fine; anywhere else, run it over Tailscale or WireGuard instead of exposing port 7070.
- Workspaces isolate files, not privileges. For untrusted code use the Docker backend, which mounts only the workspace and applies `--memory` and `--cpus`.
- An agent job's own token reaches only its own run, is written to a private file (never a command line or a log), and is revoked when the job ends.
- The standby's token can only fetch the database copy. That copy holds the admin token, as the main machine's does, so choose a standby you trust as much as the main machine.

More in [docs/security.md](docs/security.md).

## 🛠 Build from source

```sh
cargo build --release
./target/release/mito-coordinator            # prints the dashboard URL, admin token and a pairing code
./target/release/mito-worker --pair 123456   # on the same LAN it finds the coordinator by itself
```

Or boot a whole simulated network on one machine: a 32 GB workstation, an 8 GB laptop, a Pixel and a low-battery phone, each its own worker process:

```sh
scripts/local-cluster.sh                      # Windows: scripts\local-cluster.ps1
cargo run -q -p mito -- login --url localhost:7070 --token local-dev-token-change-me
cargo run -q -p mito -- status
```

```
5 of 5 devices online · 48 cores · 18.6G free of 66.7G · 0M reserved by jobs

DEVICE           STATE    OS         CPU MEMORY FREE/TOTAL SCHEDULABLE  JOBS BATTERY  AGENTS
desktop          online   windows      12        3.9G/15.7G        2.0G     0 -        claude,codex,opencode
sim-laptop       online   windows       8         4.0G/8.0G        3.0G     0 -        claude,codex,opencode
sim-old-phone    paused   android      4         3.0G/3.0G        1.5G     0 14%      claude,codex,opencode
                 └ battery 14% below 20%
```

Tests: `cargo test --workspace` runs about 300, from unit tests to real multi-worker clusters, chaos and failover. The phone app: `cd mobile && npm install && npx expo start`. See [docs/validation.md](docs/validation.md) for what has been verified on real hardware.

<details>
<summary><b>What's in this repository</b></summary>

<br>

| Path | What it is |
|---|---|
| [`crates/mito-proto`](crates/mito-proto) | The shared protocol: device info, telemetry, job specs, worker/coordinator messages, the agent table |
| [`crates/mito-coordinator`](crates/mito-coordinator) | Registry, scheduler, job lifecycle, SQLite store, HTTP API, event stream, worker endpoint, LAN beacon, dashboard |
| [`crates/mito-worker`](crates/mito-worker) | The per-device worker: telemetry, platform backends, executor, reconnecting session |
| [`crates/mito-cli`](crates/mito-cli) | `mito`: run jobs, spawn agents, follow logs, and `mito mcp`, the MCP server for agents |
| [`crates/mito-runtime`](crates/mito-runtime) | What a desktop install runs: an in-process worker, optionally the coordinator, the standby, saved settings |
| [`crates/mito-daemon`](crates/mito-daemon) | `mitod`: the background service, with a local control API for the desktop app |
| [`desktop/`](desktop) | The Electron desktop app |
| [`mobile/`](mobile) | The Android app (React Native / Expo) |
| [`dashboard/`](dashboard) | The web dashboard the coordinator serves (no build step) |
| [`weft-landing/`](weft-landing) | The website |
| [`packaging/`](packaging) | systemd, launchd, Windows Scheduled Task, Termux installer |

To publish a release, push a tag: `git tag v0.2.0 && git push origin v0.2.0`. A tag like `v0.2.0-rc1` becomes a prerelease.

</details>

<br>

<div align="center">

**If Mitochondria gives your machines a second life, [give it a ⭐](https://github.com/FirePheonix/Mitochondria/stargazers).**

Apache License 2.0 · [LICENSE](LICENSE)

</div>
