// The shapes the coordinator and the app return. Only the fields the UI reads.

export type JobState =
  | "queued" | "assigned" | "running" | "orphaned" | "paused"
  | "succeeded" | "failed" | "cancelled" | "timed_out" | "memory_exceeded";

export type JobKind =
  | { type: "shell"; script: string }
  | { type: "command"; program: string; args?: string[] }
  | { type: "agent"; agent: string; prompt: string; args?: string[] };

export interface JobSpec {
  name?: string;
  kind: JobKind;
  resources?: { mem_mb?: number; cpu?: number };
  limits?: { timeout_secs?: number };
  placement?: { device?: string };
  workspace?: unknown;
  group?: string;
  parent?: string;
  pty?: { cols: number; rows: number };
  /** Output never stored; kept in memory while it runs (sign-in terminals). */
  private?: boolean;
  continues?: string;
  [k: string]: unknown;
}

export interface ChangeSummary { files: number; insertions: number; deletions: number; too_large?: boolean }
/** A folder on the main computer that jobs on every device work on. */
export interface Workspace { name: string; path: string; projects: string[]; missing: boolean; waiting: number; auto?: boolean }
export interface WorkspaceChange { job_id: string; title: string; device?: string | null; finished_ms?: number | null; changes: ChangeSummary; applied_ms?: number | null; note?: string | null; closed?: boolean }
export interface JobChanges { base?: string; summary: ChangeSummary; stat: string; patch: string; base64?: boolean }

export interface JobSummary {
  text: string;
  turns?: number | null;
  cost_usd?: number | null;
  files_changed?: number | null;
  added?: number | null;
  removed?: number | null;
}

export interface Job {
  id: string;
  spec: JobSpec;
  state: JobState;
  device_id?: string | null;
  attempt: number;
  created_ms: number;
  started_ms?: number | null;
  finished_ms?: number | null;
  exit_code?: number | null;
  error?: string | null;
  peak_mem_mb?: number | null;
  mem_now_mb?: number | null;
  pending_reason?: string | null;
  changes?: ChangeSummary | null;
  activity?: { now: string; tool?: string | null } | null;
  agent_session?: string | null;
  summary?: JobSummary | null;
}

export interface Battery { percent: number; charging: boolean }
export interface Share { mem_mb?: number | null; cpus?: number | null; disk_mb?: number | null; disk_used_mb?: number }

export interface Device {
  info: {
    device_id: string;
    name: string;
    platform: string;
    os_version: string;
    arch: string;
    hostname: string;
    agents: { kind: string; path: string }[];
    remote_share?: boolean;
    reserve_mb?: number;
    worker_version?: string;
    /** Runs the desktop app, so it can be the standby. */
    can_standby?: boolean;
    /** Common toolchains found on the device, with a bare version number. */
    toolchains?: { name: string; version: string }[];
  };
  resources: {
    cpu_cores: number;
    cpu_usage: number;
    mem_total_mb: number;
    mem_available_mb: number;
    disk_total_mb: number;
    disk_available_mb: number;
    battery?: Battery | null;
    accepting: boolean;
    not_accepting_reason?: string | null;
    share?: Share;
    mito_mem_mb?: number;
    /** Installed agents that aren't signed in here (kinds only). */
    signed_out?: string[];
  };
  online: boolean;
  draining: boolean;
  last_seen_ms: number;
  running_jobs: string[];
  schedulable_mb: number;
}

export interface Cluster {
  devices_online: number;
  devices_total: number;
  cpu_cores: number;
  mem_total_mb: number;
  mem_available_mb: number;
  jobs_queued: number;
  jobs_running: number;
  jobs_finished: number;
  /** Where workers and clients go if the coordinator stops answering. */
  fallbacks?: string[];
  /** The device chosen as standby (its id). */
  standby?: string;
  /** This is the standby, serving because the main machine went away. */
  serving_as_standby?: boolean;
}

export interface Session {
  id: string;
  title: string;
  agent: string;
  device_id: string;
  device_name: string;
  state: JobState;
  jobs: string[];
  started_at: string;
  updated_at: string;
  summary: JobSummary | null;
  resumable: boolean;
  group: string | null;
}

export interface Schedule {
  id: string;
  name: string;
  spec: JobSpec;
  kind: "cron" | "every" | "at";
  expr: string;
  timezone: string;
  state: "active" | "paused" | "done" | "expired";
  next_fire_ms?: number | null;
  last_fire_ms?: number | null;
  run_count: number;
  /** A run is due but held back: since when, and why. */
  pending_since_ms?: number | null;
  pending_reason?: string | null;
}

/** Body of `POST /api/schedules`. Without a timezone the coordinator uses its own. */
export interface NewSchedule {
  name?: string;
  spec: JobSpec;
  kind: Schedule["kind"];
  expr: string;
  timezone?: string;
}

export interface WorkerStatus {
  state: string;
  device_id?: string;
  running_jobs: number;
  jobs_mem_mb: number;
  error?: string | null;
}

export interface Sharing { mem_mb: number | null; cpus: number | null; disk_mb: number | null; paused: boolean }

export interface AppState {
  mode: "host" | "join" | null;
  url?: string | null;
  lan_address?: string | null;
  can_control: boolean;
  is_admin: boolean;
  name: string;
  worker: WorkerStatus | null;
  sharing: Sharing;
  machine: { hostname: string; platform: string; cpu_cores: number; mem_total_mb: number; disk_total_mb: number };
  version: string;
  error?: string | null;
}

export interface LogChunk { seq: number; stream: "stdout" | "stderr" | "system"; data: string }

export interface CleanItem { kind: string; mb: number; in_use?: boolean }
export interface CleanResponse { items: CleanItem[]; freed_mb: number; skipped?: string[] }

export interface PairCode { code: string; expires_ms: number }
