import { Play, Terminal, Timer } from "lucide-react";
import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { inWorkspace, jobs as jobApi, schedules as schedApi, workspaces as wsApi } from "../lib/api";
import { AGENT_KINDS, agentName, gb } from "../lib/format";
import { navigate } from "../lib/router";
import { describe, toTiming, type Interval, type When } from "../lib/scheduleTime";
import { useStore } from "../lib/store";
import type { Device, JobSpec } from "../lib/types";
import { AgentIcon } from "./AgentIcon";
import { Button, Field, Input, Modal, Segmented, Select, Textarea } from "./ui";
import { CommandPalette } from "./CommandPalette";
import { Shortcuts } from "./Shortcuts";
import { SignIn } from "./SignIn";
import { HowItWorks } from "./HowItWorks";

interface NewSessionOpts { agent?: string; prompt?: string; device?: string }
interface ConfirmOpts { title: string; text: string; ok: string; onOk: () => Promise<unknown> | unknown }

interface Dialogs {
  newSession: (o?: NewSessionOpts) => void;
  runCommand: (script?: string) => void;
  newSchedule: () => void;
  palette: (initial?: string) => void;
  shortcuts: () => void;
  confirm: (o: ConfirmOpts) => void;
  /** Sign an agent in on a device, in a private terminal there. */
  signIn: (device: string, agent?: string) => void;
  /** The anatomy and the stories, on one sheet. */
  howItWorks: () => void;
  open: boolean;
}

const Ctx = createContext<Dialogs | null>(null);
export const useDialogs = () => {
  const c = useContext(Ctx);
  if (!c) throw new Error("useDialogs outside DialogProvider");
  return c;
};

type State =
  | { kind: "session"; o: NewSessionOpts }
  | { kind: "command"; script: string }
  | { kind: "schedule" }
  | { kind: "palette"; q: string }
  | { kind: "shortcuts" }
  | { kind: "confirm"; o: ConfirmOpts }
  | { kind: "signin"; device: string; agent: string }
  | { kind: "how" }
  | null;

export function DialogProvider({ children }: { children: ReactNode }) {
  const [s, setS] = useState<State>(null);
  const close = useCallback(() => setS(null), []);
  const value = useMemo<Dialogs>(() => ({
    newSession: (o = {}) => setS({ kind: "session", o }),
    runCommand: (script = "") => setS({ kind: "command", script }),
    newSchedule: () => setS({ kind: "schedule" }),
    palette: (initial = "") => setS((p) => (p?.kind === "palette" && p.q === initial ? null : { kind: "palette", q: initial })),
    shortcuts: () => setS({ kind: "shortcuts" }),
    confirm: (o) => setS({ kind: "confirm", o }),
    signIn: (device, agent = "claude") => setS({ kind: "signin", device, agent }),
    howItWorks: () => setS({ kind: "how" }),
    open: s != null,
  }), [s]);
  return (
    <Ctx.Provider value={value}>
      {children}
      {s?.kind === "session" && <NewSession opts={s.o} onClose={close} />}
      {s?.kind === "command" && <RunCommand script={s.script} onClose={close} />}
      {s?.kind === "schedule" && <NewSchedule onClose={close} />}
      {s?.kind === "palette" && <CommandPalette key={s.q} initial={s.q} onClose={close} />}
      {s?.kind === "shortcuts" && <Shortcuts onClose={close} />}
      {s?.kind === "confirm" && <Confirm o={s.o} onClose={close} />}
      {s?.kind === "signin" && <SignIn deviceId={s.device} agent={s.agent} onClose={close} />}
      {s?.kind === "how" && <HowItWorks onClose={close} />}
    </Ctx.Provider>
  );
}

function Confirm({ o, onClose }: { o: ConfirmOpts; onClose: () => void }) {
  const { fail } = useStore();
  const [busy, setBusy] = useState(false);
  return (
    <Modal title={o.title} onClose={onClose} width={420}
      footer={<>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="primary" disabled={busy} onClick={async () => { setBusy(true); try { await o.onOk(); onClose(); } catch (e) { setBusy(false); fail(e); } }}>{o.ok}</Button>
      </>}>
      <p className="text-muted">{o.text}</p>
    </Modal>
  );
}

function useDeviceOptions() {
  const { devices } = useStore();
  const online = devices.filter((d) => d.online);
  const agents = [...new Set([...AGENT_KINDS, ...online.flatMap((d) => d.info.agents.map((a) => a.kind))])];
  return { online, agents };
}

function AgentPicker({ agents, online, value, onChange }: { agents: string[]; online: Device[]; value: string; onChange: (k: string) => void }) {
  const installed = (k: string) => online.some((d) => d.info.agents.some((a) => a.kind === k));
  return (
    <div>
      <span className="mb-1 block text-xs font-medium text-muted">Agent</span>
      <div className="flex flex-wrap gap-1.5">
        {agents.map((k) => (
          <button key={k} type="button" aria-pressed={value === k} onClick={() => onChange(k)}
            className={`inline-flex h-8 items-center gap-2 rounded-md border px-2.5 text-sm ${value === k ? "border-ink bg-hover font-medium" : "border-line-strong text-muted hover:bg-hover"}`}>
            <AgentIcon agent={k} size={15} />{agentName(k)}
            {!installed(k) && <span className="text-[10px] text-faint">not found</span>}
          </button>
        ))}
      </div>
    </div>
  );
}

const LAST = "mito-workspace";

/** Where the work happens: a workspace (the last one used, else the first), a repository, or an empty folder. */
function useWhere() {
  const [list, setList] = useState<string[]>([]);
  const [ws, setWs] = useState("");
  const [repo, setRepo] = useState("");
  useEffect(() => {
    let dead = false;
    wsApi.list().then((all) => {
      const names = all.filter((w) => !w.missing).map((w) => w.name);
      if (dead || !names.length) return;
      setList(names);
      const last = localStorage.getItem(LAST);
      setWs(last === "" ? "" : last && names.includes(last) ? last : names[0]);
    }).catch(() => { /* the picker shows the other choices */ });
    return () => { dead = true; };
  }, []);
  const url = ws ? `mito:${ws}` : repo.trim();
  return {
    url, workspace: ws ? inWorkspace(ws) : repo.trim() ? { type: "git", url: repo.trim() } : { type: "isolated" },
    remember: () => { if (list.length) localStorage.setItem(LAST, ws); },
    fields: (
      <>
        {list.length > 0 && (
          <Field label="Workspace">
            <Select value={ws} onChange={(e) => setWs(e.target.value)}>
              {list.map((n) => <option key={n} value={n}>{n}</option>)}
              <option value="">None</option>
            </Select>
          </Field>
        )}
        {!ws && <Field label="Git repository (optional)"><Input value={repo} onChange={(e) => setRepo(e.target.value)} placeholder="https://github.com/you/app" spellCheck={false} /></Field>}
      </>
    ),
  };
}

function NewSession({ opts, onClose }: { opts: NewSessionOpts; onClose: () => void }) {
  const { fail, toast, refresh } = useStore();
  const { online, agents } = useDeviceOptions();
  const [agent, setAgent] = useState(opts.agent ?? "claude");
  const [prompt, setPrompt] = useState(opts.prompt ?? "");
  const [device, setDevice] = useState(opts.device ?? "");
  const where = useWhere();
  const [timeout, setTimeoutSecs] = useState("1800");
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    if (!prompt.trim()) return;
    where.remember();
    setBusy(true);
    try {
      const j = await jobApi.startAgent({ agent, prompt: prompt.trim(), device: device || undefined, repo: where.url || undefined, timeout_secs: Number(timeout) || undefined });
      onClose();
      toast(`${agentName(agent)} is on it`);
      navigate("jobs", j.id);
      void refresh();
    } catch (e) { fail(e); setBusy(false); }
  };

  return (
    <Modal title="New session" onClose={onClose} width={560}
      footer={<>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="primary" disabled={busy || !prompt.trim()} onClick={submit}><Play size={13} />Start</Button>
      </>}>
      <div className="space-y-4" onKeyDown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void submit(); }}>
        <AgentPicker agents={agents} online={online} value={agent} onChange={setAgent} />
        <Field label="Prompt">
          <Textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder="Fix the failing tests and explain what was wrong" className="min-h-28" />
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Device">
            <Select value={device} onChange={(e) => setDevice(e.target.value)}>
              <option value="">Auto (most free memory)</option>
              {online.map((d) => <option key={d.info.device_id} value={d.info.device_id}>{d.info.name} - {gb(d.schedulable_mb)} free</option>)}
            </Select>
          </Field>
          <Field label="Time limit (seconds)"><Input type="number" min={1} value={timeout} onChange={(e) => setTimeoutSecs(e.target.value)} /></Field>
        </div>
        {where.fields}
      </div>
    </Modal>
  );
}

function RunCommand({ script: initial, onClose }: { script: string; onClose: () => void }) {
  const { fail, toast, refresh } = useStore();
  const { online } = useDeviceOptions();
  const [script, setScript] = useState(initial);
  const [device, setDevice] = useState("");
  const [mem, setMem] = useState("256");
  const [timeout, setTimeoutSecs] = useState("");
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    if (!script.trim()) return;
    setBusy(true);
    try {
      const j = await jobApi.runCommand({ script: script.trim(), device: device || undefined, mem_mb: Number(mem) || 256, timeout_secs: Number(timeout) || undefined });
      onClose();
      toast("Command started");
      navigate("jobs", j.id);
      void refresh();
    } catch (e) { fail(e); setBusy(false); }
  };

  return (
    <Modal title="Run a command" onClose={onClose} width={520}
      footer={<>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="primary" disabled={busy || !script.trim()} onClick={submit}><Terminal size={13} />Run</Button>
      </>}>
      <div className="space-y-4" onKeyDown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void submit(); }}>
        <Field label="Command"><Textarea className="font-mono" value={script} onChange={(e) => setScript(e.target.value)} placeholder="cargo test --release" spellCheck={false} /></Field>
        <Field label="Device">
          <Select value={device} onChange={(e) => setDevice(e.target.value)}>
            <option value="">Auto (most free memory)</option>
            {online.map((d) => <option key={d.info.device_id} value={d.info.device_id}>{d.info.name} - {gb(d.schedulable_mb)} free</option>)}
          </Select>
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Memory to reserve (MB)"><Input type="number" min={16} value={mem} onChange={(e) => setMem(e.target.value)} /></Field>
          <Field label="Time limit (seconds)"><Input type="number" min={1} value={timeout} onChange={(e) => setTimeoutSecs(e.target.value)} placeholder="none" /></Field>
        </div>
      </div>
    </Modal>
  );
}

type Repeat = When["mode"];
const REPEATS: { id: Repeat; label: string }[] = [
  { id: "once", label: "Once" },
  { id: "daily", label: "Every day" },
  { id: "weekdays", label: "Weekdays" },
  { id: "weekly", label: "Every week" },
  { id: "every", label: "Repeat every" },
];
const INTERVALS: Interval[] = ["15m", "30m", "1h", "3h", "6h", "12h"];
const WEEK = [1, 2, 3, 4, 5, 6, 0];
const WEEKDAY = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/** Tomorrow as a date input wants it, in local time. */
function tomorrow() {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

function NewSchedule({ onClose }: { onClose: () => void }) {
  const { devices, fail, toast, reloadSchedules } = useStore();
  const { online, agents } = useDeviceOptions();
  const [what, setWhat] = useState<"agent" | "command">("agent");
  const [agent, setAgent] = useState("claude");
  const [prompt, setPrompt] = useState("");
  const [script, setScript] = useState("");
  const where = useWhere();
  const [device, setDevice] = useState("");
  const [repeat, setRepeat] = useState<Repeat>("once");
  const [once, setOnce] = useState<"hour" | "tonight" | "tomorrow" | "pick">("hour");
  const [date, setDate] = useState(tomorrow);
  const [time, setTime] = useState("09:00");
  const [day, setDay] = useState(1);
  const [interval, setIntervalExpr] = useState<Interval>("1h");
  const [busy, setBusy] = useState(false);

  const when: When =
    repeat === "once" ? (once === "pick" ? { mode: "once", at: "pick", date, time } : { mode: "once", at: once })
    : repeat === "every" ? { mode: "every", interval }
    : repeat === "weekly" ? { mode: "weekly", day, time }
    : { mode: repeat, time };
  const timing = toTiming(when, new Date());
  const text = (what === "agent" ? prompt : script).trim();

  const submit = async () => {
    // Worked out again: "in 1 hour" counts from now, not from when the dialog was drawn.
    const t = toTiming(when, new Date());
    if (busy || !text) return;
    if ("error" in t) return fail(t.error);
    where.remember();
    setBusy(true);
    // The coordinator stores this as it is, so an agent gets here what POST /api/agents
    // would give it: its usual memory, and no silent second run if its device is lost.
    const spec: JobSpec = {
      kind: what === "agent" ? { type: "agent", agent, prompt: text, args: [] } : { type: "shell", script: text },
      resources: { mem_mb: what === "command" ? 256 : agent === "claude" ? 768 : 512, cpu: 1 },
      limits: {},
      placement: device ? { device } : {},
      workspace: where.workspace,
      ...(what === "agent" ? { max_retries: 0 } : {}),
    };
    const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    try {
      await schedApi.create({ spec, ...t, ...(timezone ? { timezone } : {}) });
      onClose();
      toast("Schedule created");
      navigate("schedules");
      void reloadSchedules();
    } catch (e) { fail(e); setBusy(false); }
  };

  return (
    <Modal title="New schedule" onClose={onClose} width={560}
      footer={<>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="primary" disabled={busy || !text || "error" in timing} onClick={submit}><Timer size={13} />Schedule</Button>
      </>}>
      <div className="space-y-4" onKeyDown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void submit(); }}>
        <Segmented value={what} onChange={setWhat} options={[{ id: "agent", label: "Agent" }, { id: "command", label: "Command" }]} />
        {what === "agent" ? (
          <>
            <AgentPicker agents={agents} online={online} value={agent} onChange={setAgent} />
            <Field label="Prompt">
              <Textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder="Check for outdated dependencies and summarise them" className="min-h-28" />
            </Field>
          </>
        ) : (
          <Field label="Command"><Textarea className="font-mono" value={script} onChange={(e) => setScript(e.target.value)} placeholder="cargo test --release" spellCheck={false} /></Field>
        )}
        {where.fields}
        <Field label="Device">
          <Select value={device} onChange={(e) => setDevice(e.target.value)}>
            <option value="">Automatic</option>
            {devices.map((d) => <option key={d.info.device_id} value={d.info.device_id}>{d.info.name}{d.online ? "" : " (offline)"}</option>)}
          </Select>
        </Field>
        <div>
          <span className="mb-1 block text-xs font-medium text-muted">When</span>
          <Segmented value={repeat} onChange={setRepeat} options={REPEATS} />
          <div className="mt-2 grid grid-cols-2 gap-3">
            {repeat === "once" && (
              <Select aria-label="When to run" value={once} onChange={(e) => setOnce(e.target.value as typeof once)}>
                <option value="hour">In 1 hour</option>
                <option value="tonight">Tonight at 21:00</option>
                <option value="tomorrow">Tomorrow at 09:00</option>
                <option value="pick">Choose a day and time</option>
              </Select>
            )}
            {repeat === "weekly" && (
              <Select aria-label="Day of the week" value={day} onChange={(e) => setDay(Number(e.target.value))}>
                {WEEK.map((n) => <option key={n} value={n}>{WEEKDAY[n]}</option>)}
              </Select>
            )}
            {repeat === "every" && (
              <Select aria-label="Interval" value={interval} onChange={(e) => setIntervalExpr(e.target.value as Interval)}>
                {INTERVALS.map((i) => <option key={i} value={i}>{describe({ kind: "every", expr: i })}</option>)}
              </Select>
            )}
            {repeat === "once" && once === "pick" && <span />}
            {repeat === "once" && once === "pick" && <Input type="date" aria-label="Day" value={date} onChange={(e) => setDate(e.target.value)} />}
            {(repeat === "daily" || repeat === "weekdays" || repeat === "weekly" || (repeat === "once" && once === "pick")) && (
              <Input type="time" aria-label="Time" value={time} onChange={(e) => setTime(e.target.value)} />
            )}
          </div>
          {"error" in timing
            ? <span className="mt-1 block text-xs text-bad">{timing.error}</span>
            : <span className="mt-1 block text-xs text-faint">{describe(timing)}</span>}
        </div>
      </div>
    </Modal>
  );
}

