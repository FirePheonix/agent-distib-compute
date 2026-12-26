import { useEffect, useState } from "react";
import { jobs as jobApi, workspaces as wsApi } from "../lib/api";
import { useStore } from "../lib/store";
import { errorText } from "../lib/transport";
import type { JobChanges } from "../lib/types";
import { Button } from "./ui";

const decode = (c: JobChanges) => {
  if (!c.base64) return c.patch;
  try {
    const bin = atob(c.patch);
    return new TextDecoder().decode(Uint8Array.from(bin, (ch) => ch.charCodeAt(0)));
  } catch {
    return "";
  }
};

const MAX_LINES = 4000;

/** Puts a finished job's changes into its workspace's folder. */
function ApplyButton({ jobId, workspace }: { jobId: string; workspace: string }) {
  const { toast, fail } = useStore();
  const [state, setState] = useState<"checking" | "waiting" | "busy" | "applied">("checking");
  useEffect(() => {
    let dead = false;
    wsApi.changes(workspace).then((l) => { if (!dead) setState(l.find((x) => x.job_id === jobId)?.applied_ms ? "applied" : "waiting"); }).catch(() => { if (!dead) setState("waiting"); });
    return () => { dead = true; };
  }, [jobId, workspace]);
  const go = async (undo: boolean) => {
    setState("busy");
    try {
      await (undo ? wsApi.undo(jobId) : wsApi.apply(jobId));
      setState(undo ? "waiting" : "applied");
      toast(undo ? `Undone in ${workspace}` : `Applied to ${workspace}`);
    } catch (e) { setState(undo ? "applied" : "waiting"); fail(e); }
  };
  if (state === "applied") return <span className="ml-auto flex items-center gap-2 text-xs text-ok">In {workspace}<Button onClick={() => go(true)}>Undo</Button></span>;
  return <span className="ml-auto"><Button variant="primary" disabled={state !== "waiting"} onClick={() => go(false)}>{state === "busy" ? "Working…" : `Apply to ${workspace}`}</Button></span>;
}

export function ChangesView({ jobId, live, workspace }: { jobId: string; live: boolean; workspace?: string }) {
  const [c, setC] = useState<JobChanges | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let dead = false;
    setC(null); setErr(null);
    const load = () => jobApi.changes(jobId).then((x) => { if (!dead) setC(x); }).catch((e) => { if (!dead) setErr(errorText(e)); });
    void load();
    const t = live ? setInterval(load, 4000) : undefined;
    return () => { dead = true; clearInterval(t); };
  }, [jobId, live]);

  if (err) return <p className="p-4 text-muted">{/404|not found/i.test(err) ? "No changes were recorded. Only jobs in a workspace or a git repository have them." : err}</p>;
  if (!c) return <p className="p-4 text-muted">Loading changes</p>;
  if (c.summary.too_large) return <div className="p-4"><p className="text-muted">The patch is too large to show.</p><pre className="mt-2 font-mono text-xs">{c.stat}</pre></div>;
  const lines = decode(c).split("\n");
  const cut = lines.length > MAX_LINES;
  return (
    <div className="h-full overflow-auto">
      <div className="flex items-center gap-3 border-b border-line px-4 py-2 text-sm">
        <span>{c.summary.files} file{c.summary.files === 1 ? "" : "s"}</span>
        <span className="text-ok">+{c.summary.insertions}</span>
        <span className="text-bad">-{c.summary.deletions}</span>
        {workspace && !live && c.summary.files > 0 && <ApplyButton jobId={jobId} workspace={workspace} />}
        {c.base && !workspace && <span className="ml-auto font-mono text-xs text-faint">base {c.base.slice(0, 8)}</span>}
      </div>
      <pre className="p-0 font-mono text-xs leading-[18px]">
        {lines.slice(0, MAX_LINES).map((l, i) => {
          const tone = l.startsWith("+++") || l.startsWith("---") || l.startsWith("diff ") || l.startsWith("index ") ? "text-faint font-medium"
            : l.startsWith("@@") ? "text-info bg-hover" : l.startsWith("+") ? "text-ok bg-ok/10" : l.startsWith("-") ? "text-bad bg-bad/10" : "text-muted";
          return <div key={i} className={`whitespace-pre-wrap break-all px-4 ${tone}`}>{l || " "}</div>;
        })}
      </pre>
      {cut && <p className="p-4 text-xs text-faint">Showing the first {MAX_LINES} lines.</p>}
    </div>
  );
}
