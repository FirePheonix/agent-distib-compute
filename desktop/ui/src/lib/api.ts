import { errorText, invoke } from "./transport";
import type {
  AppState, Cluster, CleanResponse, Device, Job, JobChanges, JobSpec, LogChunk, NewSchedule, PairCode, Schedule,Session, Share, Workspace, WorkspaceChange } from "./types";

type Method = "GET" | "POST" | "PUT" | "DELETE" | "PATCH";

export const call = <T>(method: Method, path: string, body?: unknown): Promise<T> =>
  invoke<T>("api", { method, path, body: body ?? null });

const id = encodeURIComponent;

/** The coordinator is older than sessions and has no such route. */
export class SessionsUnsupported extends Error {
  constructor() {
    super("Update the network to use sessions");
  }
}

const looksMissing = (e: unknown) => /\b404\b|not found/i.test(errorText(e));

export const app = {
  state: () => invoke<AppState>("state"),
  host: (name: string | null) => invoke<AppState>("host_here", { name }),
  join: (address: string, code: string, name: string | null) => invoke<AppState>("join", { address, code, name }),
  leave: () => invoke<AppState>("leave"),
  setSharing: (sharing: AppState["sharing"]) => invoke<AppState>("set_sharing", { sharing }),
  autostartGet: () => invoke<boolean>("autostart_get"),
  autostartSet: (enabled: boolean) => invoke<boolean>("autostart_set", { enabled }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  /** An agent's sign-in page, printed in a sign-in terminal (the app checks it's one). */
  openSignIn: (url: string) => invoke<void>("open_sign_in", { url }),
};

export const jobs = {
  list: () => call<Job[]>("GET", "/api/jobs?limit=500"),
  get: (jobId: string) => call<Job>("GET", `/api/jobs/${id(jobId)}`),
  action: (jobId: string, what: "pause" | "resume" | "cancel") => call<Job>("POST", `/api/jobs/${id(jobId)}/${what}`),
  rerun: (spec: JobSpec) => call<Job>("POST", "/api/jobs", spec),
  logs: (jobId: string, after: number | null) =>
    call<LogChunk[]>("GET", `/api/jobs/${id(jobId)}/logs${after == null ? "" : `?after=${after}`}`),
  changes: (jobId: string) => call<JobChanges>("GET", `/api/jobs/${id(jobId)}/changes`),
  runCommand: (o: { script: string; device?: string; mem_mb?: number; timeout_secs?: number }) =>
    call<Job>("POST", "/api/jobs", {
      kind: { type: "shell", script: o.script },
      resources: { mem_mb: o.mem_mb || 256, cpu: 1 },
      limits: o.timeout_secs ? { timeout_secs: o.timeout_secs } : {},
      placement: o.device ? { device: o.device } : {},
      workspace: { type: "isolated" },
    }),
  startAgent: (o: { agent: string; prompt: string; device?: string; repo?: string; timeout_secs?: number }) =>
    call<Job>("POST", "/api/agents", {
      agent: o.agent,
      prompt: o.prompt,
      args: [],
      ...(o.device ? { device: o.device } : {}),
      ...(o.repo ? { repo: o.repo } : {}),
      ...(o.timeout_secs ? { timeout_secs: o.timeout_secs } : {}),
    }),
  openTerminal: (o: { name: string; script: string; device?: string; path?: string; mem_mb: number; cols: number; rows: number; private?: boolean }) =>
    call<Job>("POST", "/api/jobs", {
      name: o.name,
      kind: { type: "shell", script: o.script },
      resources: { mem_mb: o.mem_mb, cpu: 1 },
      limits: {},
      placement: o.device ? { device: o.device } : {},
      workspace: o.path ? { type: "path", path: o.path } : { type: "isolated" },
      pty: { cols: o.cols, rows: o.rows },
      ...(o.private ? { private: true } : {}),
    }),
  input: (jobId: string, data: string) => call("POST", `/api/jobs/${id(jobId)}/input`, { data }),
  resize: (jobId: string, cols: number, rows: number) => call("POST", `/api/jobs/${id(jobId)}/resize`, { cols, rows }),
};

export const sessions = {
  /** Newest activity first. Throws SessionsUnsupported on an older coordinator. */
  list: async (limit = 50): Promise<Session[]> => {
    try {
      return await call<Session[]>("GET", `/api/sessions?limit=${limit}`);
    } catch (e) {
      if (looksMissing(e)) throw new SessionsUnsupported();
      throw e;
    }
  },
  /** Continue the session from its newest job. 409 means the parent is still running. */
  continue: async (jobId: string, prompt: string, timeout_secs?: number): Promise<Job> => {
    try {
      return await call<Job>("POST", `/api/jobs/${id(jobId)}/continue`, { prompt, ...(timeout_secs ? { timeout_secs } : {}) });
    } catch (e) {
      if (looksMissing(e) && /^\s*404/.test(errorText(e))) throw new SessionsUnsupported();
      throw e;
    }
  },
};

export const devices = {
  list: () => call<Device[]>("GET", "/api/devices"),
  cluster: () => call<Cluster>("GET", "/api/cluster"),
  setStandby: (device: string | null) => call<Cluster>("POST", "/api/standby", { device }),
  drain: (deviceId: string, drain: boolean) => call<Device>("POST", `/api/devices/${id(deviceId)}/drain`, { drain }),
  forget: (deviceId: string) => call("DELETE", `/api/devices/${id(deviceId)}`),
  setShare: (deviceId: string, share: Share) => call("PUT", `/api/devices/${id(deviceId)}/share`, share),
  clean: (deviceId: string, kinds: string[], dryRun: boolean) =>
    call<CleanResponse>("POST", `/api/devices/${id(deviceId)}/clean`, { kinds, dry_run: dryRun }),
  pairCode: (body: { role: string; with_worker?: boolean }) => call<PairCode>("POST", "/api/pair/code", body),
};

export const workspaces = {
  /** None on a coordinator from before workspaces. */
  list: async (): Promise<Workspace[]> => {
    try {
      return await call<Workspace[]>("GET", "/api/workspaces");
    } catch (e) {
      if (looksMissing(e)) return [];
      throw e;
    }
  },
  changes: (name: string) => call<WorkspaceChange[]>("GET", `/api/workspaces/${id(name)}/changes`),
  add: (path: string) => call<{ name: string }>("POST", "/api/workspaces", { path, create: true }),
  remove: (name: string) => call("DELETE", `/api/workspaces/${id(name)}`),
  /** Put a job's changes into its workspace's folder. */
  apply: (jobId: string) => call<{ workspace: string; files: number }>("POST", `/api/jobs/${id(jobId)}/apply`, {}),
  /** Take them out of the folder again; later changes stay. */
  undo: (jobId: string) => call("POST", `/api/jobs/${id(jobId)}/undo`, {}),
  /** Whether changes go into the folder by themselves when a job succeeds. */
  setAuto: (name: string, auto: boolean) => call("POST", `/api/workspaces/${id(name)}`, { auto }),
};

/** A job's `workspace` for the workspace called `name`: a git source the main computer serves. */
export const inWorkspace = (name: string) => ({ type: "git", url: `mito:${name}` });
/** The workspace a job runs in, if it runs in one. */
export const workspaceOf = (w: unknown): string | undefined => {
  const url = (w as { url?: string } | undefined)?.url;
  return url?.startsWith("mito:") ? url.slice(5) : undefined;
};

export const schedules = {
  list: async (): Promise<Schedule[]> => {
    try {
      return await call<Schedule[]>("GET", "/api/schedules");
    } catch (e) {
      if (looksMissing(e)) return [];
      throw e;
    }
  },
  create: (body: NewSchedule) => call<Schedule>("POST", "/api/schedules", body),
  action: (scheduleId: string, what: "pause" | "resume" | "run-now") => call("POST", `/api/schedules/${id(scheduleId)}/${what}`),
  remove: (scheduleId: string) => call("DELETE", `/api/schedules/${id(scheduleId)}`),
};

/** This computer's coding agents and Mitochondria's MCP server. */
export type AgentLine = { agent: string; state: "connected" | "ready" | "missing" | "failed"; detail: string };
export const agents = {
  status: () => invoke<{ agents: AgentLine[]; mito: string }>("agents_status"),
  connect: () => invoke<{ agents: AgentLine[]; note?: string; mito: string }>("agents_connect"),
};
