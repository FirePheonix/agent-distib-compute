// Fixture data for design work without a backend (?mock or VITE_MOCK=1).
// It answers the same commands and API paths the real transport does.
import type { AppState, Device, Job, JobChanges, JobState, LogChunk, NewSchedule, Schedule, Session, WorkspaceChange } from "./types";

const now = Date.now();
const min = 60_000;

let app: AppState = {
  mode: new URLSearchParams(location.search).has("onboard") ? null : "host",
  url: "http://127.0.0.1:7070",
  lan_address: "192.168.1.20:7070",
  can_control: true,
  is_admin: true,
  name: "Home",
  worker: { state: "connected", device_id: "dev-desktop", running_jobs: 2, jobs_mem_mb: 1800 },
  sharing: { mem_mb: 12288, cpus: 6, disk_mb: null, paused: false },
  machine: { hostname: "workstation", platform: "windows", cpu_cores: 12, mem_total_mb: 32768, disk_total_mb: 953_000 },
  version: "0.1.3",
};
let autostart = true;

const dev = (id: string, name: string, platform: string, os: string, o: Partial<Device["resources"]> & { online?: boolean; agents?: string[]; running?: string[]; draining?: boolean; tools?: Record<string, string> } = {}): Device => ({
  info: {
    device_id: id, name, platform, os_version: os, arch: "x86_64", hostname: name.toUpperCase(),
    agents: (o.agents ?? []).map((k) => ({ kind: k, path: `/usr/bin/${k}` })), remote_share: true, reserve_mb: 2048, worker_version: "0.1.3",
    can_standby: platform !== "android",
    toolchains: Object.entries(o.tools ?? {}).map(([name, version]) => ({ name, version })),
  },
  resources: {
    cpu_cores: o.cpu_cores ?? 8, cpu_usage: o.cpu_usage ?? 18, mem_total_mb: o.mem_total_mb ?? 16384, mem_available_mb: o.mem_available_mb ?? 9000,
    disk_total_mb: 512_000, disk_available_mb: 240_000, battery: o.battery ?? null, accepting: o.accepting ?? true,
    not_accepting_reason: o.not_accepting_reason ?? null, share: { mem_mb: o.share?.mem_mb ?? null, cpus: null, disk_mb: null, disk_used_mb: 4200 }, mito_mem_mb: 90,
  },
  online: o.online ?? true, draining: o.draining ?? false, last_seen_ms: o.online === false ? now - 3 * 3_600_000 : now,
  running_jobs: o.running ?? [], schedulable_mb: Math.max(0, (o.mem_available_mb ?? 9000) - 2048),
});

const devices: Device[] = [
  dev("dev-desktop", "desktop", "windows", "Windows 11", { cpu_cores: 12, mem_total_mb: 32768, mem_available_mb: 17400, cpu_usage: 34, share: { mem_mb: 12288 }, agents: ["claude", "codex", "opencode"], running: ["j-refactor", "j-bench"], tools: { node: "22.12.0", python: "3.11.15", rust: "1.97.1", go: "1.27.4", git: "2.46.0", docker: "29.10.2" } }),
  dev("dev-mbp", "macbook", "macos", "macOS 15.2", { cpu_cores: 10, mem_total_mb: 16384, mem_available_mb: 6100, cpu_usage: 52, battery: { percent: 64, charging: false }, agents: ["claude", "gemini"], running: ["j-docs"], tools: { node: "20.18.1", python: "3.12.4", git: "2.47.1" } }),
  dev("dev-linux", "build-box", "linux", "Ubuntu 24.04", { cpu_cores: 16, mem_total_mb: 65536, mem_available_mb: 52000, cpu_usage: 6, agents: ["claude", "codex", "aider"], running: [], tools: { node: "22.12.0", python: "3.12.3", rust: "1.97.1", gcc: "13.3.0", cmake: "3.28.3", git: "2.43.0" } }),
  dev("dev-pixel", "pixel", "android", "Android 15", { cpu_cores: 8, mem_total_mb: 8192, mem_available_mb: 2100, online: false, agents: [] }),
];
// build-box has Claude Code but hasn't signed it in: the app offers to.
devices[2].resources.signed_out = ["claude"];
/** Sign-in terminals the person has answered, by job id. */
const signInCodes = new Map<string, string>();

const agentSpec = (agent: string, prompt: string, extra: Record<string, unknown> = {}) => ({ name: `${agent} agent`, kind: { type: "agent" as const, agent, prompt, args: [] }, resources: { mem_mb: 1024, cpu: 1 }, limits: { timeout_secs: 1800 }, ...extra });
const shellSpec = (script: string) => ({ kind: { type: "shell" as const, script }, resources: { mem_mb: 256, cpu: 1 }, limits: {} });

const job = (id: string, spec: Job["spec"], state: JobState, device: string | null, ago: number, o: Partial<Job> = {}): Job => ({
  id, spec, state, device_id: device, attempt: 1, created_ms: now - ago * min,
  started_ms: state === "queued" ? null : now - (ago - 0.3) * min,
  finished_ms: ["succeeded", "failed", "cancelled", "timed_out", "memory_exceeded"].includes(state) ? now - (ago - 4) * min : null,
  ...o,
});

const summary = (text: string, turns: number, cost: number, files: number, added: number, removed: number) => ({ text, turns, cost_usd: cost, files_changed: files, added, removed });

let jobs: Job[] = [
  job("t-claude", { ...shellSpec("claude"), name: "Claude Code", pty: { cols: 120, rows: 32 }, workspace: { type: "path", path: "D:\\projects\\mito" } }, "running", "dev-desktop", 22, { mem_now_mb: 610 }),
  job("t-shell", { ...shellSpec("bash -l"), name: "Shell", pty: { cols: 120, rows: 32 } }, "running", "dev-linux", 14, { mem_now_mb: 48 }),
  job("t-codex", { ...shellSpec("codex"), name: "Codex", pty: { cols: 120, rows: 32 } }, "queued", "dev-mbp", 1, { pending_reason: "waiting for memory on macbook" }),
  job("j-refactor", agentSpec("claude", "Refactor the scheduler so placement and retries live in separate modules", { pty: undefined }), "running", "dev-desktop", 9, { mem_now_mb: 1240, activity: { now: "Editing crates/mito-coordinator/src/place.rs" }, changes: { files: 4, insertions: 212, deletions: 87 } }),
  job("j-bench", shellSpec("cargo bench --workspace -- --save-baseline main"), "running", "dev-desktop", 6, { mem_now_mb: 560 }),
  job("j-docs", agentSpec("gemini", "Write the setup guide for Android with screenshots placeholders"), "running", "dev-mbp", 14, { mem_now_mb: 700, activity: { now: "Reading docs/android.md" } }),
  job("j-queue1", agentSpec("codex", "Add retry with backoff to the worker websocket reconnect"), "queued", null, 2, { pending_reason: "all devices are busy with agents" }),
  job("j-queue2", shellSpec("npm run e2e"), "queued", null, 1, { pending_reason: "waiting for 2 GB of memory" }),
  job("j-auth", agentSpec("claude", "Fix the flaky pairing code test and explain what was wrong"), "succeeded", "dev-linux", 55, {
    agent_session: "5f0c2a9e-1b7d-4c3e-9a51-2d8f6b0e7c14", changes: { files: 2, insertions: 31, deletions: 9 },
    summary: summary("The test raced the code expiry timer. I made the clock injectable, pinned it in the test and added a case for the last second. All 41 tests in mito-coordinator pass.", 11, 0.42, 2, 31, 9),
  }),
  job("j-auth2", agentSpec("claude", "Also cover the case where the code is used twice", { continues: "j-auth" }), "succeeded", "dev-linux", 30, {
    agent_session: "5f0c2a9e-1b7d-4c3e-9a51-2d8f6b0e7c14", changes: { files: 1, insertions: 24, deletions: 0 },
    summary: summary("A second use now returns 410 and the test asserts it. No other behaviour changed.", 5, 0.18, 1, 24, 0),
  }),
  job("j-lint", shellSpec("cargo clippy --workspace -- -D warnings"), "failed", "dev-linux", 80, { exit_code: 101, error: "clippy found 3 warnings" }),
  job("j-ui", agentSpec("claude", "Move the sharing sliders into a settings page"), "failed", "dev-mbp", 120, { error: "the workspace of j-ui ran out of disk", exit_code: 1 }),
  job("j-tests", shellSpec("cargo test --workspace"), "succeeded", "dev-linux", 150, { exit_code: 0 }),
  job("j-codex1", agentSpec("codex", "Port the memory bar to the phone app"), "succeeded", "dev-desktop", 300, {
    changes: { files: 6, insertions: 140, deletions: 22 }, summary: summary("The phone app now draws the same segments as the desktop. Added a snapshot test for three devices.", 8, 0.31, 6, 140, 22),
  }),
  job("j-aider", agentSpec("aider", "Rename Loom lanes to devices in the dashboard copy"), "cancelled", "dev-linux", 420),
  job("j-oom", shellSpec("python train.py --epochs 40"), "memory_exceeded", "dev-pixel", 600, { error: "used more than the 2 GB it asked for" }),
];

const sessionOf = (id: string, title: string, agent: string, chain: string[], state: JobState, device: string, resumable: boolean, s: Job["summary"], group: string | null = null): Session => {
  const last = jobs.find((j) => j.id === chain[chain.length - 1])!;
  const first = jobs.find((j) => j.id === chain[0])!;
  return {
    id, title, agent, device_id: device, device_name: devices.find((d) => d.info.device_id === device)?.info.name ?? device, state, jobs: chain,
    started_at: new Date(first.created_ms).toISOString(), updated_at: new Date(last.finished_ms ?? last.created_ms).toISOString(), summary: s ?? null, resumable, group,
  };
};

const sessions = (): Session[] => [
  sessionOf("j-refactor", "Refactor the scheduler so placement and retries live in separate modules", "claude", ["j-refactor"], "running", "dev-desktop", false, null),
  sessionOf("j-auth", "Fix the flaky pairing code test and explain what was wrong", "claude", ["j-auth", "j-auth2"], "succeeded", "dev-linux", true, jobs.find((j) => j.id === "j-auth2")!.summary!),
  sessionOf("j-codex1", "Port the memory bar to the phone app", "codex", ["j-codex1"], "succeeded", "dev-desktop", true, jobs.find((j) => j.id === "j-codex1")!.summary!),
  sessionOf("j-ui", "Move the sharing sliders into a settings page", "claude", ["j-ui"], "failed", "dev-mbp", false, null),
  sessionOf("j-aider", "Rename Loom lanes to devices in the dashboard copy", "aider", ["j-aider"], "cancelled", "dev-linux", true, null),
];

const workspaceChanges: WorkspaceChange[] = [
  { job_id: "j-codex1", title: "codex: Port the memory bar to the phone app", device: "pixel-8", finished_ms: Date.now() - 4 * 60_000, changes: { files: 6, insertions: 140, deletions: 22 }, note: "the same lines changed in the workspace, and job 7c1d could not combine them" },
  { job_id: "j-auth", title: "claude: Fix the flaky pairing code test", device: "build-box", finished_ms: Date.now() - 50 * 60_000, changes: { files: 2, insertions: 31, deletions: 9 }, applied_ms: Date.now() - 40 * 60_000 },
];
let schedulesData: Schedule[] = [
  { id: "s1", name: "Nightly tests", spec: shellSpec("cargo test --workspace"), kind: "cron", expr: "0 2 * * *", timezone: "Asia/Kolkata", state: "active", next_fire_ms: now + 6 * 3_600_000, last_fire_ms: now - 18 * 3_600_000, run_count: 12, pending_since_ms: now - 4 * min, pending_reason: "the previous run is still going" },
  { id: "s2", name: "Dependency review", spec: agentSpec("claude", "Check for outdated crates and open a summary"), kind: "every", expr: "7d", timezone: "Asia/Kolkata", state: "paused", next_fire_ms: null, last_fire_ms: now - 5 * 86_400_000, run_count: 3 },
];

const claudeLog = (j: Job): LogChunk[] => {
  const sid = j.agent_session ?? "5f0c2a9e-1b7d-4c3e-9a51-2d8f6b0e7c14";
  const line = (o: unknown) => JSON.stringify(o);
  const a = (content: unknown[]) => line({ type: "assistant", message: { id: "m", type: "message", role: "assistant", model: "claude-sonnet-5-5", content, usage: { input_tokens: 1200, output_tokens: 40 } }, session_id: sid });
  const r = (id: string, content: string) => line({ type: "user", message: { role: "user", content: [{ tool_use_id: id, type: "tool_result", content }] }, session_id: sid });
  const lines = [
    line({ type: "system", subtype: "init", cwd: "/workspace", session_id: sid, tools: ["Bash", "Read", "Edit"], model: "claude-sonnet-5-5" }),
    a([{ type: "text", text: "I'll start by reading the test and the code it exercises." }]),
    a([{ type: "tool_use", id: "t1", name: "Read", input: { file_path: "crates/mito-coordinator/src/pairing.rs" } }]),
    r("t1", Array.from({ length: 12 }, (_, i) => `${i + 1}  fn pair_code_${i}() {}`).join("\n")),
    a([{ type: "tool_use", id: "t2", name: "Edit", input: { file_path: "crates/mito-coordinator/src/pairing.rs", old_string: "Instant::now()", new_string: "self.clock.now()" } }]),
    r("t2", "The file has been updated."),
    a([{ type: "tool_use", id: "t3", name: "Bash", input: { command: "cargo test -p mito-coordinator pairing", description: "Run the pairing tests" } }]),
    r("t3", "running 41 tests\ntest result: ok. 41 passed; 0 failed"),
    a([{ type: "text", text: "The test raced the code expiry timer. The clock is now injectable and pinned in the test." }]),
  ];
  if (!["running", "assigned"].includes(j.state)) lines.push(line({ type: "result", subtype: "success", is_error: false, result: j.summary?.text ?? "Done.", num_turns: j.summary?.turns ?? 4, total_cost_usd: j.summary?.cost_usd ?? 0.2, duration_ms: 240000, session_id: sid }));
  return lines.map((data, i) => ({ seq: i, stream: "stdout", data: data + "\n" }));
};

const E = "\u001b[";
/** What Claude Code's first run prints in a sign-in terminal (a stand-in link). */
const signInLog = (j: Job): LogChunk[] => {
  const url = "https://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response_type=code&redirect_uri=https%3A%2F%2Fconsole.anthropic.com%2Foauth%2Fcode%2Fcallback&scope=user%3Ainference&state=mock";
  const lines = [
    `${E}38;5;209m✻${E}0m Welcome to ${E}1mClaude Code${E}0m`, "",
    " Select login method:", "",
    ` ${E}38;5;209m❯ 1. Claude account with subscription${E}0m`, "   2. Anthropic Console account", "",
    `${E}2mBrowser didn't open? Use the url below to sign in:${E}0m`, "",
    url.slice(0, 100), url.slice(100), "",
    " Paste code here if prompted > ",
  ];
  const code = signInCodes.get(j.id);
  if (code != null) lines.push("*".repeat(Math.min(code.length, 24)), "", `${E}32m✔${E}0m Login successful. You can close this terminal.`);
  return lines.map((data, seq) => ({ seq, stream: "stdout", data: data + "\r\n", ts_ms: now }) as LogChunk);
};
const ptyLog = (j: Job): LogChunk[] => {
  const lines = j.spec.name === "Claude Code" ? [
    `${E}38;5;209m✻${E}0m ${E}1mClaude Code${E}0m  ${E}2mD:\\projects\\mito${E}0m`, "",
    `${E}2m>${E}0m make the pairing code test stop flaking`, "",
    `${E}38;5;209m●${E}0m I'll look at how the test reads the clock.`, "",
    `${E}32m●${E}0m ${E}1mRead${E}0m(crates/mito-coordinator/src/pairing.rs)`,
    `  ${E}2m⎿  Read 214 lines${E}0m`,
    `${E}32m●${E}0m ${E}1mUpdate${E}0m(crates/mito-coordinator/src/pairing.rs)`,
    `  ${E}2m⎿  Updated with 2 additions and 1 removal${E}0m`,
    `${E}32m●${E}0m ${E}1mBash${E}0m(cargo test -p mito-coordinator pairing)`,
    `  ${E}2m⎿  test result: ok. 12 passed; 0 failed${E}0m`, "",
    `${E}38;5;209m●${E}0m The test used the wall clock; it now uses the injected clock, so it can't race the expiry.`, "",
    `${E}2m╭────────────────────────────────────────────────────────────╮${E}0m`,
    `${E}2m│${E}0m > ${E}2m                                                          │${E}0m`,
    `${E}2m╰────────────────────────────────────────────────────────────╯${E}0m`,
  ] : [
    `${E}32mdev@build-box${E}0m:${E}34m~/mito${E}0m$ git status --short`, " M crates/mito-worker/src/pty.rs",
    `${E}32mdev@build-box${E}0m:${E}34m~/mito${E}0m$ cargo test -p mito-worker pty`, "   Compiling mito-worker v0.1.3",
    `${E}32m    Finished${E}0m test [unoptimized + debuginfo] target(s) in 18.02s`, "test result: ok. 6 passed; 0 failed",
    `${E}32mdev@build-box${E}0m:${E}34m~/mito${E}0m$ `,
  ];
  return lines.map((data, i) => ({ seq: i, stream: "stdout", data: data + (i === lines.length - 1 && !j.spec.name?.startsWith("Claude") ? "" : "\r\n") }));
};

const shellLog = (j: Job): LogChunk[] => {
  const k = j.spec.kind.type === "shell" ? j.spec.kind.script : "";
  const out = [`$ ${k}`, "   Compiling mito-proto v0.1.3", "   Compiling mito-coordinator v0.1.3", "\u001b[32m    Finished\u001b[0m dev [unoptimized + debuginfo] target(s) in 41.20s", j.state === "failed" ? "\u001b[31merror\u001b[0m: could not compile `mito-worker`" : "test result: ok. 218 passed"];
  return out.map((data, i) => ({ seq: i, stream: "stdout", data: data + "\n" }));
};

const PATCH = `diff --git a/crates/mito-coordinator/src/pairing.rs b/crates/mito-coordinator/src/pairing.rs
index 3c1e2a1..9d04b7e 100644
--- a/crates/mito-coordinator/src/pairing.rs
+++ b/crates/mito-coordinator/src/pairing.rs
@@ -14,7 +14,9 @@ impl Pairing {
-    let now = Instant::now();
+    let now = self.clock.now();
     if code.expires_at <= now {
         return Err(PairError::Expired);
     }
+    if code.used {
+        return Err(PairError::AlreadyUsed);
+    }
     Ok(code)
 }
`;

const changesFor = (j: Job): JobChanges => ({
  base: "9d04b7e", summary: j.changes ?? { files: 1, insertions: 3, deletions: 1 },
  stat: " crates/mito-coordinator/src/pairing.rs | 4 +++-\n 1 file changed, 3 insertions(+), 1 deletion(-)", patch: PATCH,
});

const wait = <T>(v: T, ms = 60): Promise<T> => new Promise((r) => setTimeout(() => r(v), ms));
const missing = (what: string) => Promise.reject(new Error(`404 ${what} not found`));
let seq = 100;
let standby: string | null = "dev-desktop";

async function route(method: string, path: string, body: any): Promise<unknown> {
  const [p, query = ""] = path.split("?");
  const parts = p.split("/").filter(Boolean).slice(1).map(decodeURIComponent); // drop "api"
  const [a, id, sub] = parts;
  const m = method.toUpperCase();
  if (a === "jobs" && !id) {
    if (m === "GET") return jobs;
    const j = job(`j-new${++seq}`, body, "queued", body?.placement?.device ?? null, 0, { pending_reason: "finding a device" });
    jobs = [j, ...jobs];
    return j;
  }
  if (a === "agents") {
    const spec = agentSpec(body.agent, body.prompt);
    const j = job(`j-new${++seq}`, spec, "running", body.device ?? "dev-linux", 0, { mem_now_mb: 300 });
    jobs = [j, ...jobs];
    return j;
  }
  if (a === "jobs" && id) {
    const j = jobs.find((x) => x.id === id);
    if (!j) return missing("job");
    if (!sub) return j;
    if (sub === "logs") {
      const all = j.spec.private ? signInLog(j) : j.spec.pty ? ptyLog(j) : j.spec.kind.type === "agent" && j.spec.kind.agent === "claude" ? claudeLog(j) : shellLog(j);
      const after = /after=(\d+)/.exec(query);
      return all.filter((c) => (after ? c.seq > Number(after[1]) : true));
    }
    if (sub === "changes") return j.changes ? changesFor(j) : missing("change record");
    if (sub === "continue") {
      if (!["succeeded", "failed", "cancelled", "timed_out", "memory_exceeded"].includes(j.state)) return Promise.reject(new Error("this session is still running"));
      const n = job(`j-new${++seq}`, agentSpec((j.spec.kind as { agent: string }).agent, body.prompt, { continues: j.id }), "running", j.device_id ?? "dev-linux", 0, { mem_now_mb: 400 });
      jobs = [n, ...jobs];
      return n;
    }
    if (sub === "input" && j.spec.private && typeof body?.data === "string") {
      const typed = (signInCodes.get(j.id) ?? "") + body.data.replace(/[\r\n]/g, "");
      signInCodes.set(j.id, typed);
      if (/[\r\n]/.test(body.data) && typed) {
        // The login lands on the device: it stops reporting Claude as signed out.
        const d = devices.find((x) => x.info.device_id === j.device_id);
        setTimeout(() => { if (d) d.resources.signed_out = []; j.state = "succeeded"; }, 1200);
      }
      return null;
    }
    if (sub === "resize" || sub === "input") return null;
    if (["pause", "resume", "cancel"].includes(sub)) {
      j.state = sub === "pause" ? "paused" : sub === "resume" ? "running" : "cancelled";
      return j;
    }
    return null;
  }
  if (a === "sessions") return sessions();
  if (a === "devices") {
    if (!id) return devices;
    const d = devices.find((x) => x.info.device_id === id);
    if (!d) return missing("device");
    if (sub === "clean") {
      const items = [{ kind: "workspaces", mb: 3400 }, { kind: "snapshots", mb: 120 }, { kind: "box-packages", mb: 860 }, { kind: "box-tmp", mb: 0 }];
      return wait({ items, freed_mb: body?.dry_run ? 0 : 4380, skipped: [] }, 500);
    }
    if (sub === "share") { d.resources.share = { ...d.resources.share, ...body }; return null; }
    if (sub === "drain") { d.draining = body?.drain ?? true; return d; }
    if (m === "DELETE") return null;
  }
  if (a === "standby") {
    standby = body?.device ? devices.find((d) => d.info.device_id === body.device || d.info.name === body.device)?.info.device_id ?? null : null;
    return route("GET", "/api/cluster", null);
  }
  if (a === "cluster") {
    const on = devices.filter((d) => d.online);
    return { devices_online: on.length, devices_total: devices.length, cpu_cores: on.reduce((s, d) => s + d.resources.cpu_cores, 0), mem_total_mb: on.reduce((s, d) => s + d.resources.mem_total_mb, 0), mem_available_mb: on.reduce((s, d) => s + d.resources.mem_available_mb, 0), jobs_queued: jobs.filter((j) => j.state === "queued").length, jobs_running: jobs.filter((j) => j.state === "running").length, jobs_finished: jobs.filter((j) => j.state === "succeeded").length, ...(standby ? { standby, fallbacks: ["192.168.1.20:7070"] } : {}) };
  }
  if (a === "workspaces") {
    if (sub === "changes") return workspaceChanges;
    if (m === "POST") return { name: String(body?.path ?? "").split(/[\\/]/).filter(Boolean).pop()?.toLowerCase() ?? "workspace" };
    return [{ name: "shop", path: "D:\\projects\\shop", projects: ["api", "phone", "web"], missing: false, waiting: 1, auto: true }];
  }
  if (a === "schedules") {
    if (m !== "POST" || id) return schedulesData;
    const b = body as NewSchedule;
    const every = /^(\d+)([mh])$/.exec(b.expr);
    // A stand-in next run: cron isn't worked out here.
    const next = b.kind === "at" ? Date.parse(b.expr) : Date.now() + (every ? Number(every[1]) * (every[2] === "h" ? 60 : 1) * min : 24 * 60 * min);
    const k = b.spec.kind;
    const name = b.name ?? (k.type === "agent" ? `${k.agent}: ${k.prompt}` : k.type === "shell" ? k.script : k.program).slice(0, 40);
    const s: Schedule = { id: `s${++seq}`, name, spec: b.spec, kind: b.kind, expr: b.expr, timezone: b.timezone ?? "UTC", state: "active", next_fire_ms: next, run_count: 0 };
    schedulesData = [...schedulesData, s];
    return s;
  }
  if (a === "pair") return { code: String(100000 + Math.floor(Math.random() * 899999)), expires_ms: Date.now() + 10 * min };
  return missing(p);
}

export async function mockInvoke(cmd: string, args?: object): Promise<unknown> {
  const a = (args ?? {}) as Record<string, any>;
  switch (cmd) {
    case "state": return wait(structuredClone(app), 20);
    case "api": return wait(await route(a.method, a.path, a.body));
    case "host_here": app = { ...app, mode: "host" }; return app;
    case "join": app = { ...app, mode: "join", is_admin: false }; return app;
    case "leave": app = { ...app, mode: null, worker: null }; return app;
    case "set_sharing": app = { ...app, sharing: a.sharing }; return app;
    case "autostart_get": return autostart;
    case "autostart_set": autostart = !!a.enabled; return autostart;
    case "open_url": return null;
    case "open_sign_in": return null;
    case "agents_status": return wait({ mito: "C:\\Program Files\\Mitochondria\\resources\\mito.exe", agents: [
      { agent: "claude", state: "ready", detail: "would run `claude mcp add --scope user mito -- mito mcp`" },
      { agent: "codex", state: "ready", detail: "would update C:\\Users\\you\\.codex\\config.toml" },
      { agent: "gemini", state: "missing", detail: "not installed, skipped" },
      { agent: "opencode", state: "missing", detail: "not installed, skipped" },
    ] }, 300);
    case "agents_connect": return wait({ mito: "mito.exe", agents: [
      { agent: "claude", state: "connected", detail: "added (user scope)" },
      { agent: "codex", state: "connected", detail: "added to C:\\Users\\you\\.codex\\config.toml" },
      { agent: "gemini", state: "missing", detail: "not installed, skipped" },
      { agent: "opencode", state: "missing", detail: "not installed, skipped" },
    ] }, 900);
    default: throw new Error(`unknown command ${cmd}`);
  }
}
