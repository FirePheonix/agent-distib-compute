import { kvDel, kvGet, kvSet } from "./kv";
import type { DeviceView, Job, JobSpec, LogChunk, MitoEvent, NewSchedule, Schedule, JobChanges, Workspace, WorkspaceChange } from "./types";

export interface Session {
  url: string;
  /** For the API. */
  token: string;
  /** For sharing this phone (the worker); missing for controller-only codes. */
  workerToken?: string;
  role?: "admin" | "client" | "worker";
}

const KEY = "mito-session";

export function normalizeUrl(input: string): string {
  let u = input.trim().replace(/\/+$/, "");
  const m = /^(https?):\/\//i.exec(u);
  const scheme = m ? m[1].toLowerCase() : "http";
  u = m ? u.slice(m[0].length) : u;
  u = u.replace(/\/.*$/, ""); // drop any path
  // A bare IPv6 address has several colons and no brackets.
  if (!u.startsWith("[") && (u.match(/:/g) ?? []).length > 1) u = `[${u}]`;
  const hasPort = /:\d+$/.test(u);
  // https without a port is a reverse proxy on 443: keep the scheme's default.
  if (hasPort || scheme === "https") return `${scheme}://${u}`;
  return `${scheme}://${u}:7070`;
}

export async function loadSession(): Promise<Session | null> {
  try {
    const raw = await kvGet(KEY);
    if (!raw) return null;
    const s = JSON.parse(raw) as Session;
    if (typeof s?.url !== "string" || typeof s?.token !== "string") throw new Error("malformed session");
    return s;
  } catch {
    // Undecryptable (e.g. after a backup restore) or corrupt: treat as signed out.
    await kvDel(KEY).catch(() => {});
    return null;
  }
}

export async function saveSession(s: Session | null) {
  if (s) await kvSet(KEY, JSON.stringify(s));
  else await kvDel(KEY);
}

const TIMEOUT_MS = 15_000;

/** fetch with a timeout; a stalled coordinator becomes an error, not a hang. */
export async function fetchT(url: string, init: RequestInit = {}, ms = TIMEOUT_MS): Promise<Response> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), ms);
  try {
    return await fetch(url, { ...init, signal: ctl.signal });
  } catch (e) {
    if (ctl.signal.aborted) throw new Error(`No answer from ${url.split("/api")[0]} after ${ms / 1000}s`);
    throw e;
  } finally {
    clearTimeout(timer);
  }
}

/** Read a response as JSON; a non-JSON body (e.g. an HTML error page) yields null. */
async function readJson(r: Response): Promise<any> {
  const text = await r.text();
  if (!text) return null;
  try { return JSON.parse(text); } catch { return null; }
}

function failure(r: Response, body: any, what: string): Error {
  return new Error(body?.error ?? `${what} failed: ${r.status}${r.statusText ? ` ${r.statusText}` : ""}`);
}

/** Check that a session works against the coordinator. */
export async function verify(s: Session): Promise<void> {
  const r = await fetchT(`${s.url}/api/cluster`, { headers: { Authorization: `Bearer ${s.token}` } });
  if (!r.ok) throw new Error(r.status === 401 ? "That token was not accepted." : `Coordinator answered ${r.status}${r.statusText ? ` ${r.statusText}` : ""}`);
}

/** Trade a 6-digit pairing code for a token. */
export async function pair(url: string, code: string): Promise<Session> {
  const base = normalizeUrl(url);
  const r = await fetchT(`${base}/api/pair`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code: code.replace(/\s/g, ""), client_name: "Mitochondria phone app" }),
  });
  const body = (await readJson(r)) ?? {};
  if (!r.ok) throw failure(r, body, "pairing");
  if (typeof body.token !== "string") throw new Error("That address did not answer like a Mitochondria coordinator.");
  if (body.role === "worker") {
    throw new Error("That code is for a worker. On your computer choose Add a device, then Mitochondria app (laptop or phone).");
  }
  const workerToken = body.worker_token ?? (body.role === "admin" ? body.token : undefined);
  return { url: base, token: body.token, workerToken, role: body.role };
}

export class Api {
  constructor(public s: Session) {}

  private async req<T>(path: string, init: RequestInit = {}): Promise<T> {
    const r = await fetchT(this.s.url + path, {
      ...init,
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${this.s.token}` },
    });
    const body = await readJson(r);
    if (!r.ok) throw failure(r, body, "request");
    return body as T;
  }

  devices = () => this.req<DeviceView[]>("/api/devices");
  jobs = () => this.req<Job[]>("/api/jobs?limit=300");
  submit = (spec: JobSpec) => this.req<Job>("/api/jobs", { method: "POST", body: JSON.stringify(spec) });
  job = (id: string) => this.req<Job>(`/api/jobs/${id}`);
  cancel = (id: string) => this.req<Job>(`/api/jobs/${id}/cancel`, { method: "POST", body: "{}" });
  drain = (id: string, drain: boolean) =>
    this.req<DeviceView>(`/api/devices/${id}/drain`, { method: "POST", body: JSON.stringify({ drain }) });
  logs = (id: string, after?: number) =>
    this.req<LogChunk[]>(`/api/jobs/${id}/logs?limit=5000${after != null ? `&after=${after}` : ""}`);
  /** Type into a running job that has a terminal. */
  input = (id: string, data: string) =>
    this.req<{ ok: boolean }>(`/api/jobs/${id}/input`, { method: "POST", body: JSON.stringify({ data }) });
  resize = (id: string, cols: number, rows: number) =>
    this.req<{ ok: boolean }>(`/api/jobs/${id}/resize`, { method: "POST", body: JSON.stringify({ cols, rows }) });
  /** Open a terminal job: a shell script run in a pty, the same body the desktop sends. */
  openTerminal = (o: { name: string; script: string; device?: string; path?: string; mem_mb: number; cols: number; rows: number; private?: boolean }) =>
    this.submit({
      name: o.name,
      kind: { type: "shell", script: o.script },
      resources: { mem_mb: o.mem_mb, cpu: 1 },
      limits: {},
      placement: o.device ? { device: o.device } : {},
      workspace: o.path ? { type: "path", path: o.path } : { type: "isolated" },
      pty: { cols: o.cols, rows: o.rows },
      ...(o.private ? { private: true } : {}),
    });
  /** None on a coordinator from before workspaces. */
  workspaces = () => this.req<Workspace[]>("/api/workspaces").catch((e: Error) => { if (/404/.test(e.message)) return [] as Workspace[]; throw e; });
  workspaceChanges = (name: string) => this.req<WorkspaceChange[]>(`/api/workspaces/${encodeURIComponent(name)}/changes`);
  changes = (id: string) => this.req<JobChanges>(`/api/jobs/${id}/changes`);
  /** Put a job's changes into its workspace's folder on the main computer. */
  applyChanges = (id: string) => this.req<{ workspace: string }>(`/api/jobs/${id}/apply`, { method: "POST", body: "{}" });
  /** Take them out of the folder again; later changes stay. */
  undoChanges = (id: string) => this.req<{ workspace: string }>(`/api/jobs/${id}/undo`, { method: "POST", body: "{}" });
  /** Whether changes go into the folder by themselves when a job succeeds. */
  setWorkspaceAuto = (name: string, auto: boolean) => this.req<{ auto: boolean }>(`/api/workspaces/${encodeURIComponent(name)}`, { method: "POST", body: JSON.stringify({ auto }) });
  schedules = () => this.req<Schedule[]>("/api/schedules");
  createSchedule = (s: NewSchedule) => this.req<Schedule>("/api/schedules", { method: "POST", body: JSON.stringify(s) });
  scheduleAction = (id: string, action: "pause" | "resume" | "run-now") =>
    this.req<unknown>(`/api/schedules/${id}/${action}`, { method: "POST", body: "{}" });
  deleteSchedule = (id: string) => this.req<unknown>(`/api/schedules/${id}`, { method: "DELETE" });
  pairCode = () => this.req<{ code: string; expires_ms: number }>("/api/pair/code", { method: "POST", body: "{}" });

  /** Live events; reconnects until `close()` is called. */
  events(onEvent: (e: MitoEvent) => void, onStatus: (live: boolean) => void): { close: () => void } {
    let ws: WebSocket | null = null;
    let closed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const open = () => {
      const url = this.s.url.replace(/^http/, "ws") + `/api/events?token=${encodeURIComponent(this.s.token)}`;
      ws = new WebSocket(url);
      ws.onopen = () => onStatus(true);
      ws.onmessage = (m) => {
        try { onEvent(JSON.parse(String(m.data))); } catch { /* ignore */ }
      };
      ws.onclose = () => {
        onStatus(false);
        if (!closed) timer = setTimeout(open, 2000);
      };
    };
    open();
    return { close: () => { closed = true; clearTimeout(timer); ws?.close(); } };
  }
}
