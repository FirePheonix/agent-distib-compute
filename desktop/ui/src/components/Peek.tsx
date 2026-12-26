import { Maximize2, Pause, Play, RotateCw, Send, Square, X } from "lucide-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { jobs as jobApi, sessions as sessApi, SessionsUnsupported } from "../lib/api";
import { ago, dur, gb, isDone, jobAgent, jobNote, jobTitle, jobWhat, shortId, time, agentName } from "../lib/format";
import { navigate, type Page } from "../lib/router";
import { useStore } from "../lib/store";
import type { Job, Session } from "../lib/types";
import { errorText } from "../lib/transport";
import { workspaceOf } from "../lib/api";
import { ChangesView } from "./Changes";
import { AgentChip, DeviceChip } from "./jobparts";
import { TerminalView, TranscriptView, useThreadLog } from "./Transcript";
import { Button, Chip, IconButton, Kv, StateChip, StateIcon, Tabs, Textarea } from "./ui";
import { MemoryBar } from "./MemoryBar";
import { useDialogs } from "./dialogs";
import { Banner } from "./ui";

/** The right-hand panel (about 45% wide), or the whole page when `full`. */
export function PeekFrame({ title, id, page, full, onClose, actions, children }: { title: ReactNode; id: string; page: Page; full: boolean; onClose: () => void; actions?: ReactNode; children: ReactNode }) {
  useEffect(() => {
    const on = (e: KeyboardEvent) => { if (e.key === "Escape" && !document.querySelector("[role=dialog]")) onClose(); };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, [onClose]);
  return (
    <section aria-label="Details" className={`slide-in flex min-h-0 min-w-0 flex-col g-canvas ${full ? "flex-1" : "w-[45%] min-w-[420px] max-w-[760px] shrink-0 border-l border-line"}`}>
      <header className="flex h-11 shrink-0 items-center gap-2 border-b border-line px-3">
        <div className="min-w-0 flex-1 truncate font-medium">{title}</div>
        {actions}
        <IconButton label={full ? "Back to the list" : "Open as a page"} onClick={() => navigate(page, id, !full)}><Maximize2 size={14} /></IconButton>
        <IconButton label="Close" onClick={onClose}><X size={15} /></IconButton>
      </header>
      {children}
    </section>
  );
}

type Tab = "summary" | "transcript" | "terminal" | "changes" | "details";

export function JobPeek({ jobId, full, page = "jobs", session }: { jobId: string; full: boolean; page?: Page; session?: Session }) {
  const store = useStore();
  const { job: lookup, jobs, fail, toast, refresh } = store;
  const dlg = useDialogs();
  const [focusId, setFocusId] = useState<string | null>(null);
  const baseId = session ? session.jobs[session.jobs.length - 1] : jobId;
  const shownId = focusId && session?.jobs.includes(focusId) ? focusId : baseId;
  const job = lookup(shownId);
  const [tab, setTab] = useState<Tab>("summary");
  const log = useThreadLog(job);
  const isAgent = job?.spec.kind.type === "agent";

  useEffect(() => { setFocusId(null); setTab("summary"); }, [jobId]);

  if (!job) {
    return (
      <PeekFrame title="Loading" id={jobId} page={page} full={full} onClose={() => navigate(page)}>
        <p className="p-4 text-muted">{jobs.length ? "This job is gone or not loaded yet." : "Loading"}</p>
      </PeekFrame>
    );
  }

  const act = async (what: "pause" | "resume" | "cancel" | "rerun") => {
    try {
      if (what === "rerun") { const n = await jobApi.rerun(job.spec); toast("Started again"); navigate("jobs", n.id); }
      else await jobApi.action(job.id, what);
      void refresh();
    } catch (e) { fail(e); }
  };
  const confirmCancel = () => dlg.confirm({ title: "Cancel this job?", text: "It stops now. Work it already did stays in its workspace.", ok: "Cancel job", onOk: () => act("cancel") });

  const tabs: { id: Tab; label: string }[] = [
    { id: "summary", label: "Summary" },
    ...(isAgent ? [{ id: "transcript" as const, label: "Transcript" }] : []),
    { id: "terminal", label: job.spec.pty ? "Terminal" : "Output" },
    ...(job.changes || isAgent ? [{ id: "changes" as const, label: job.changes ? `Changes (${job.changes.files})` : "Changes" }] : []),
    { id: "details", label: "Details" },
  ];
  const cur = tabs.some((t) => t.id === tab) ? tab : "summary";
  const active = !isDone(job);

  return (
    <PeekFrame id={session?.id ?? job.id} page={page} full={full} onClose={() => navigate(page)}
      title={<span className="flex items-center gap-2"><StateIcon state={job.state} /><span className="font-mono text-xs text-faint">{shortId(session?.id ?? job.id)}</span><span className="truncate">{session?.title ?? jobTitle(job)}</span></span>}
      actions={
        <>
          {job.state === "paused" && <Button size="sm" onClick={() => act("resume")}><Play size={12} />Resume</Button>}
          {["running", "assigned"].includes(job.state) && <Button size="sm" onClick={() => act("pause")}><Pause size={12} />Pause</Button>}
          {active ? <Button size="sm" variant="danger" onClick={confirmCancel}><Square size={12} />Cancel</Button> : <Button size="sm" onClick={() => act("rerun")}><RotateCw size={12} />Run again</Button>}
        </>
      }>
      <Tabs value={cur} onChange={setTab} tabs={tabs} />
      <div className="min-h-0 flex-1 overflow-hidden">
        {cur === "summary" && <SummaryTab job={job} session={session} log={log} focusId={shownId} onFocus={setFocusId} />}
        {cur === "transcript" && <TranscriptView log={log} />}
        {cur === "terminal" && <TerminalView job={job} log={log} />}
        {cur === "changes" && <ChangesView jobId={job.id} live={active} workspace={workspaceOf(job.spec.workspace)} />}
        {cur === "details" && <DetailsTab job={job} />}
      </div>
      {session && <Composer session={session} onSent={(id) => { void refresh(); navigate("sessions", id); }} />}
    </PeekFrame>
  );
}

function Stat({ label, value }: { label: string; value: ReactNode }) {
  return <div className="rounded-md border border-line px-3 py-2"><div className="text-xs text-faint">{label}</div><div className="text-base font-medium tabular-nums">{value}</div></div>;
}

function SummaryTab({ job, session, log, focusId, onFocus }: { job: Job; session?: Session; log: ReturnType<typeof useThreadLog>; focusId: string; onFocus: (id: string) => void }) {
  const { job: lookup } = useStore();
  const res = log?.tr?.result?.();
  const s = job.summary ?? session?.summary ?? null;
  const text = s?.text || res?.text || null;
  const turns = s?.turns ?? res?.turns;
  const cost = s?.cost_usd ?? res?.cost_usd;
  const files = s?.files_changed ?? job.changes?.files;
  const added = s?.added ?? job.changes?.insertions;
  const removed = s?.removed ?? job.changes?.deletions;
  const chain = session?.jobs.map((id) => lookup(id)).filter((j): j is Job => !!j) ?? [];
  const agent = jobAgent(job);
  return (
    <div className="h-full space-y-5 overflow-auto p-4">
      <div className="flex flex-wrap items-center gap-1.5">
        <StateChip state={job.state} />
        {agent && <AgentChip agent={agent} />}
        <DeviceChip name={useStore().deviceName(job.device_id) ?? undefined} />
        <span className="text-xs text-faint">{jobNote(job)}</span>
      </div>
      {job.activity && !isDone(job) && <div className="rounded-md border border-line px-3 py-2 text-muted"><span className="mr-2 inline-block size-1.5 animate-pulse rounded-full bg-info" />{job.activity.now}</div>}
      {job.error && <Banner tone="error">{job.error}</Banner>}
      <div>
        <h4 className="mb-1.5 text-xs font-medium text-faint">{agent ? "Prompt" : "Runs"}</h4>
        <p className="whitespace-pre-wrap break-words font-mono text-sm">{jobWhat(job)}</p>
      </div>
      {text && (
        <div>
          <h4 className="mb-1.5 text-xs font-medium text-faint">{agent ? "Result" : "Summary"}</h4>
          <p className="whitespace-pre-wrap break-words leading-6">{text}</p>
        </div>
      )}
      {(turns != null || cost != null || files != null) && (
        <div className="grid grid-cols-4 gap-2">
          <Stat label="Turns" value={turns ?? "-"} />
          <Stat label="Cost" value={cost != null ? `$${cost.toFixed(2)}` : "-"} />
          <Stat label="Files" value={files ?? "-"} />
          <Stat label="Lines" value={added != null || removed != null ? <><span className="text-ok">+{added ?? 0}</span> <span className="text-bad">-{removed ?? 0}</span></> : "-"} />
        </div>
      )}
      {chain.length > 1 && (
        <div>
          <h4 className="mb-1.5 text-xs font-medium text-faint">Steps in this session</h4>
          <ul className="overflow-hidden rounded-md border border-line">
            {chain.map((j) => (
              <li key={j.id}>
                <button type="button" onClick={() => onFocus(j.id)} className={`flex h-9 w-full items-center gap-2 border-b border-line px-3 text-left last:border-0 hover:bg-hover ${j.id === focusId ? "bg-active" : ""}`}>
                  <StateIcon state={j.state} /><span className="min-w-0 flex-1 truncate">{jobWhat(j)}</span><span className="text-xs text-faint">{ago(j.created_ms)}</span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function DetailsTab({ job }: { job: Job }) {
  const { device, devices, jobs, deviceName } = useStore();
  const d = device(job.device_id);
  return (
    <div className="h-full space-y-5 overflow-auto p-4">
      <Kv rows={[
        ["Job ID", <span className="font-mono">{job.id}</span>],
        ["Device", `${deviceName(job.device_id) ?? "-"}${job.attempt > 1 ? ` (attempt ${job.attempt})` : ""}`],
        ["Kind", job.spec.kind.type],
        [job.spec.kind.type === "agent" ? "Prompt" : "Runs", <span className="font-mono">{jobWhat(job)}</span>],
        ["Waiting", job.pending_reason],
        ["Error", job.error && <span className="text-bad">{job.error}</span>],
        ["Memory", job.mem_now_mb != null && globalThis.MitoMemoryBar ? globalThis.MitoMemoryBar.jobLine(job) : `${gb(job.spec.resources?.mem_mb ?? 0)} reserved${job.peak_mem_mb ? `, peak ${gb(job.peak_mem_mb)}` : ""}`],
        ["Created", time(job.created_ms)],
        ["Ran for", job.started_ms ? dur((job.finished_ms || Date.now()) - job.started_ms) : "-"],
        ["Exit code", job.exit_code != null ? String(job.exit_code) : null],
        ["Agent session", job.agent_session ? <span className="font-mono">{job.agent_session}</span> : null],
      ]} />
      {d && d.online && (
        <div>
          <h4 className="mb-2 text-xs font-medium text-faint">Memory on {d.info.name}</h4>
          <MemoryBar device={d} jobs={jobs} />
        </div>
      )}
      <span className="hidden">{devices.length}</span>
    </div>
  );
}

// ----- continue composer ---------------------------------------------------------------

function whyNot(s: Session): string | null {
  if (s.resumable) return null;
  if (s.state === "running" || s.state === "assigned" || s.state === "queued" || s.state === "paused") return "This session is still working. You can continue it when it stops.";
  return "This session can't be continued: its agent can't resume and no summary was captured.";
}

function Composer({ session, onSent }: { session: Session; onSent: (id: string) => void }) {
  const { fail, toast } = useStore();
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const reason = useMemo(() => whyNot(session), [session]);
  const newest = session.jobs[session.jobs.length - 1];
  const native = session.agent === "claude" || session.agent === "codex";

  const send = async () => {
    if (!text.trim() || reason) return;
    setBusy(true);
    try {
      await sessApi.continue(newest, text.trim());
      setText("");
      toast(`${agentName(session.agent)} continues on ${session.device_name}`);
      onSent(session.id);
    } catch (e) {
      if (e instanceof SessionsUnsupported) toast("Update the network to continue sessions", true);
      else if (/409|still running|already/i.test(errorText(e))) toast("This session is already running. Wait for it to finish.", true);
      else fail(e);
    } finally { setBusy(false); }
  };

  return (
    <div className="shrink-0 border-t border-line p-3">
      {reason ? (
        <p className="rounded-md bg-hover px-3 py-2 text-sm text-muted">{reason}</p>
      ) : (
        <div className="rounded-lg border border-line-strong focus-within:border-ink">
          <Textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="Continue this session" rows={2}
            onKeyDown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); void send(); } }}
            className="min-h-0 resize-none border-0 bg-transparent focus:border-0" />
          <div className="flex items-center gap-2 px-2 pb-2 text-xs text-faint">
            <Chip><span className="size-1.5 rounded-full bg-ok" />{session.device_name}</Chip>
            <span>{native ? "Resumes the agent's own session" : "Starts with this session's summary"}</span>
            <Button variant="primary" size="sm" className="ml-auto" disabled={busy || !text.trim()} onClick={send}><Send size={12} />Continue</Button>
          </div>
        </div>
      )}
    </div>
  );
}
