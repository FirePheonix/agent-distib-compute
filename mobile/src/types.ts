// Mirrors crates/mito-proto (the coordinator's JSON).

export type Platform = "linux" | "macos" | "windows" | "android" | "other";

export interface Battery { percent: number; charging: boolean }

export interface Resources {
  cpu_cores: number;
  cpu_usage: number;
  mem_total_mb: number;
  mem_available_mb: number;
  disk_total_mb: number;
  disk_available_mb: number;
  battery?: Battery;
  accepting: boolean;
  not_accepting_reason?: string;
  /** What the owner lets Mitochondria use here. */
  share?: { mem_mb?: number | null; cpus?: number | null; disk_mb?: number | null; disk_used_mb?: number };
  /** Memory the Mitochondria worker itself uses. */
  mito_mem_mb?: number;
  /** Agents installed here that say they aren't signed in; their jobs skip this device. */
  signed_out?: string[];
}

export interface DeviceInfo {
  device_id: string;
  name: string;
  platform: Platform;
  os_version: string;
  arch: string;
  hostname: string;
  backends: string[];
  agents: { kind: string; path: string }[];
  tags: string[];
  max_concurrent_jobs: number;
  reserve_mb: number;
  worker_version: string;
  /** Other devices may change this device's sharing limits (default true). */
  remote_share?: boolean;
}

export interface DeviceView {
  info: DeviceInfo;
  resources: Resources;
  online: boolean;
  draining: boolean;
  last_seen_ms: number;
  connected_ms?: number | null;
  running_jobs: string[];
  reserved_mb: number;
  schedulable_mb: number;
}

export type JobKind =
  | { type: "command"; program: string; args: string[] }
  | { type: "shell"; script: string }
  | { type: "agent"; agent: string; prompt: string; args: string[] };

export type JobState =
  | "queued" | "assigned" | "running" | "orphaned"
  | "succeeded" | "failed" | "cancelled" | "timed_out" | "memory_exceeded";

/** A folder on the main computer that jobs on every device work on. */
export interface Workspace { name: string; path: string; projects: string[]; missing: boolean; waiting: number; auto?: boolean }
export interface WorkspaceChange { job_id: string; title: string; device?: string; finished_ms?: number; changes: ChangeSummary; applied_ms?: number | null; note?: string; closed?: boolean }
export interface JobChanges { summary: ChangeSummary; stat: string; patch: string; base64?: boolean }

export interface JobSpec {
  name?: string;
  kind: JobKind;
  env?: Record<string, string>;
  workspace?: { type: "isolated" } | { type: "git"; url: string; rev?: string } | { type: "path"; path: string };
  resources?: { mem_mb: number; cpu?: number };
  limits?: { timeout_secs?: number; max_mem_mb?: number };
  placement?: { device?: string; platform?: Platform; tags?: string[] };
  /** Where it runs on the device: "linuxbox" is the phone's Ubuntu. */
  backend?: "process" | "docker" | "linuxbox";
  max_retries?: number;
  /** The orchestrator session that started this job. */
  group?: string;
  /** The job that started this one. */
  parent?: string;
  /** Set when the job runs in a terminal you can type into. */
  pty?: { cols: number; rows: number };
  /** Its output is never stored or broadcast (a sign-in terminal). */
  private?: boolean;
}

export interface Activity { now: string; tool?: string; turns: number; tokens: number; cost_usd?: number; done: boolean; at_ms: number }
export interface ChangeSummary { files: number; insertions: number; deletions: number; too_large?: boolean }

export interface Job {
  id: string;
  spec: Required<Pick<JobSpec, "kind">> & JobSpec & { resources: { mem_mb: number; cpu: number } };
  state: JobState;
  device_id?: string;
  attempt: number;
  created_ms: number;
  started_ms?: number;
  finished_ms?: number;
  exit_code?: number;
  error?: string;
  peak_mem_mb?: number;
  pending_reason?: string;
  activity?: Activity;
  mem_now_mb?: number;
  changes?: ChangeSummary;
}

export interface LogChunk { seq: number; stream: "stdout" | "stderr" | "system"; data: string; ts_ms: number }

/** A saved job and when to run it. */
export interface Schedule {
  id: string;
  name: string;
  spec: JobSpec;
  kind: "cron" | "every" | "at";
  expr: string;
  /** IANA zone the cron expression is read in. */
  timezone: string;
  state: "active" | "paused" | "done" | "expired";
  next_fire_ms?: number;
  last_fire_ms?: number;
  run_count: number;
  /** A run is due but held back, and why. */
  pending_since_ms?: number;
  pending_reason?: string;
}

export type NewSchedule = Pick<Schedule, "spec" | "kind" | "expr"> & { name?: string; timezone?: string };

export type MitoEvent =
  | { type: "device"; device: DeviceView }
  | { type: "job"; job: Job }
  | { type: "log"; job_id: string; chunk: LogChunk }
  | { type: "lagged"; missed: number };

export const ACTIVE: JobState[] = ["assigned", "running", "orphaned"];
export const isTerminal = (s: JobState) => !ACTIVE.includes(s) && s !== "queued";
