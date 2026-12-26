// A workspace is a git source the main computer serves: `mito:<name>`.
import type { JobSpec } from "./types";

const URL = "mito:";
export const inWorkspace = (name: string): NonNullable<JobSpec["workspace"]> => ({ type: "git", url: URL + name });

/** The workspace a job runs in, if it runs in one. */
export function workspaceOf(spec: Pick<JobSpec, "workspace">): string | undefined {
  const w = spec.workspace;
  return w?.type === "git" && w.url.startsWith(URL) ? w.url.slice(URL.length) : undefined;
}

/** Where a job works, in words. */
export function placeOf(spec: Pick<JobSpec, "workspace">): string {
  const w = spec.workspace;
  return workspaceOf(spec) ?? (w?.type === "git" ? w.url : w?.type === "path" ? w.path : "None");
}
