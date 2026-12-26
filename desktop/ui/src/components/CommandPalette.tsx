import { FolderGit2,
  Bot, ChevronRight, Cpu, Hash, HelpCircle, Home, Keyboard, Layers, ListChecks, Moon, PanelLeft, Pause, Play, Plus, Settings, Smartphone, SquareTerminal, Sun, Terminal, Timer, Workflow,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { app as appApi } from "../lib/api";
import { agentName, ago, jobAgent, jobTitle, stateLabel } from "../lib/format";
import { navigate, type Page } from "../lib/router";
import { useStore } from "../lib/store";
import { useTheme } from "../lib/theme";
import { AgentIcon } from "./AgentIcon";
import { useDialogs } from "./dialogs";
import { useLayout } from "./layout";
import { PlatformIcon } from "./PlatformIcon";
import { StateIcon } from "./ui";

/**
 * Quick open, dropped from the top of the window. A prefix picks the mode:
 *   >  actions and pages      !  run a shell command     ?  ask an agent
 *   #  find a job             @  find a device           (none) everything
 */
type Mode = ">" | "!" | "?" | "#" | "@" | "";
const MODES: Mode[] = [">", "!", "?", "#", "@"];

interface Item {
  id: string;
  label: ReactNode;
  text: string;        // what the filter matches against
  hint?: ReactNode;    // dim text after the label
  right?: ReactNode;   // keys or a note at the right edge
  icon: ReactNode;
  run: () => void;
  keep?: boolean;      // choosing it changes the query instead of closing
  section?: string;
}

function Keys({ k }: { k: string[] }) {
  return (
    <span className="flex items-center gap-1 text-[11px] text-faint">
      {k.map((x, i) => (
        <span key={i} className="flex items-center gap-1">
          {i > 0 && <span>+</span>}
          <kbd className="inline-flex h-5 min-w-5 items-center justify-center rounded-[4px] border border-line-strong bg-chip px-1.5 font-sans text-[11px] text-muted">{x}</kbd>
        </span>
      ))}
    </span>
  );
}

export function CommandPalette({ onClose, initial = "" }: { onClose: () => void; initial?: string }) {
  const store = useStore();
  const d = useDialogs();
  const { toggle: toggleSidebar } = useLayout();
  const [pref, setTheme] = useTheme();
  const [q, setQ] = useState(initial);
  const [sel, setSel] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const { app, sessions, jobs, devices } = store;

  const mode: Mode = MODES.includes(q.slice(0, 1) as Mode) ? (q.slice(0, 1) as Mode) : "";
  const rest = (mode ? q.slice(1) : q).trim();
  const dark = document.documentElement.classList.contains("dark");
  const control = !!app?.can_control;

  const actions = useMemo<Item[]>(() => {
    if (!app) return [];
    const go = (page: Page, label: string, icon: ReactNode, keys?: string[]): Item => ({ id: `go-${page}`, label: `Go to ${label}`, text: `go ${label} page`, icon, right: keys && <Keys k={keys} />, run: () => navigate(page) });
    const out: Item[] = [];
    if (control) out.push(
      { id: "new-session", label: "New session", text: "new session agent start", icon: <Plus size={15} />, right: <Keys k={["N"]} />, run: () => d.newSession() },
      { id: "run-command", label: "Run a command", text: "run command shell", icon: <Terminal size={15} />, right: <Keys k={["C"]} />, run: () => d.runCommand() },
      { id: "new-schedule", label: "New schedule", hint: "run later or on a repeat", text: "new schedule timer later repeat every cron", icon: <Timer size={15} />, run: () => d.newSchedule() },
      { id: "terminal", label: "Open a terminal", hint: "Claude Code, Codex or a shell on any device", text: "terminal open claude codex shell interactive", icon: <SquareTerminal size={15} />, right: <Keys k={["G", "T"]} />, run: () => navigate("terminals") },
    );
    if (app.is_admin) out.push({ id: "pair", label: "Add a device", hint: "get a one-time code", text: "add pair device phone code", icon: <Smartphone size={15} />, run: () => navigate("settings", "network") });
    if (app.worker) out.push({
      id: "sharing", label: app.sharing.paused ? "Resume sharing this computer" : "Pause sharing this computer", text: "sharing pause resume", icon: app.sharing.paused ? <Play size={15} /> : <Pause size={15} />,
      run: () => appApi.setSharing({ ...app.sharing, paused: !app.sharing.paused }).then(store.setApp).then(() => store.toast(app.sharing.paused ? "Sharing resumed" : "Sharing paused")).catch(store.fail),
    });
    out.push(
      { id: "theme", label: dark ? "Switch to light theme" : "Switch to dark theme", text: "theme light dark appearance", icon: dark ? <Sun size={15} /> : <Moon size={15} />, run: () => setTheme(dark || pref === "dark" ? "light" : "dark") },
      { id: "sidebar", label: "Show or hide the sidebar", text: "sidebar toggle hide show", icon: <PanelLeft size={15} />, right: <Keys k={["Ctrl", "B"]} />, run: toggleSidebar },
      { id: "keys", label: "Keyboard shortcuts", text: "keyboard shortcuts help", icon: <Keyboard size={15} />, right: <Keys k={["?"]} />, run: () => d.shortcuts() },
    );
    if (control) out.push(
      go("home", "Home", <Home size={15} />, ["G", "H"]), go("sessions", "Sessions", <Layers size={15} />, ["G", "S"]), go("terminals", "Terminals", <SquareTerminal size={15} />, ["G", "T"]), go("jobs", "Jobs", <ListChecks size={15} />, ["G", "J"]),
      go("devices", "Devices", <Cpu size={15} />, ["G", "D"]), go("loom", "Loom", <Workflow size={15} />, ["G", "L"]), go("schedules", "Schedules", <Timer size={15} />), go("workspaces", "Workspaces", <FolderGit2 size={15} />),
    );
    else out.push(go("home", "Home", <Home size={15} />));
    out.push(go("settings", "Settings", <Settings size={15} />));
    return out;
  }, [app, control, dark, pref, d, store, setTheme, toggleSidebar]);

  const jobItems = useMemo<Item[]>(() => jobs.slice(0, 60).map((j) => {
    const agent = jobAgent(j);
    return {
      id: `job-${j.id}`, label: jobTitle(j), text: `${jobTitle(j)} ${j.id} ${agent ?? "shell"}`,
      icon: <StateIcon state={j.state} size={15} />, hint: agent ? agentName(agent) : "shell",
      right: <span className="text-xs text-faint">{stateLabel(j.state)} · {ago(j.created_ms)}</span>, run: () => navigate("jobs", j.id),
    };
  }), [jobs]);

  const sessionItems = useMemo<Item[]>(() => sessions.slice(0, 40).map((s) => ({
    id: `ses-${s.id}`, label: s.title, text: `${s.title} ${s.agent} session`, icon: <AgentIcon agent={s.agent} size={15} />,
    hint: s.resumable ? "can continue" : undefined, right: <span className="text-xs text-faint">{ago(Date.parse(s.updated_at))}</span>, run: () => navigate("sessions", s.id),
  })), [sessions]);

  const deviceItems = useMemo<Item[]>(() => devices.map((dv) => ({
    id: `dev-${dv.info.device_id}`, label: dv.info.name, text: `${dv.info.name} ${dv.info.platform} ${dv.info.hostname} device`,
    icon: <PlatformIcon platform={dv.info.platform} size={15} />, hint: dv.info.os_version,
    right: <span className={`text-xs ${dv.online ? "text-ok" : "text-faint"}`}>{dv.online ? "online" : "offline"}</span>, run: () => navigate("devices", dv.info.device_id),
  })), [devices]);

  const shown = useMemo<Item[]>(() => {
    const words = rest.toLowerCase().split(/\s+/).filter(Boolean);
    const match = (xs: Item[]) => xs.filter((i) => words.every((w) => i.text.toLowerCase().includes(w)));
    const setMode = (m: Mode) => () => { setQ(m); input.current?.focus(); };
    if (mode === ">") return match(actions);
    if (mode === "#") return match(jobItems).slice(0, 40);
    if (mode === "@") return match(deviceItems);
    if (mode === "!") {
      if (!control) return [];
      return [{ id: "run", label: rest ? <>Run <code className="font-mono text-[12.5px]">{rest}</code></> : "Type a shell command to run", text: "", hint: rest ? "on the best device" : undefined, icon: <Terminal size={15} />, right: rest ? <Keys k={["Enter"]} /> : undefined, run: () => rest ? d.runCommand(rest) : undefined, keep: !rest }];
    }
    if (mode === "?") {
      if (!control) return [];
      const agents = [...new Set(["claude", ...devices.flatMap((dv) => dv.info.agents.map((a) => a.kind))])];
      return agents.map((a) => ({ id: `ask-${a}`, label: rest ? <>Ask {agentName(a)}: <span className="text-muted">{rest}</span></> : `Ask ${agentName(a)}`, text: a, icon: <AgentIcon agent={a} size={15} />, right: a === "claude" && rest ? <Keys k={["Enter"]} /> : undefined, run: () => d.newSession({ agent: a, prompt: rest }) }));
    }
    if (!rest) {
      const modes: Item[] = [
        { id: "m>", label: "Show and run actions", hint: ">", text: "", icon: <ChevronRight size={15} />, right: <Keys k={["Ctrl", "Shift", "P"]} />, run: setMode(">"), keep: true, section: "Go" },
        ...(control ? [
          { id: "m!", label: "Run a shell command", hint: "!", text: "", icon: <Terminal size={15} />, right: <Keys k={["C"]} />, run: setMode("!"), keep: true },
          { id: "m?", label: "Ask an agent", hint: "?", text: "", icon: <Bot size={15} />, right: <Keys k={["N"]} />, run: setMode("?"), keep: true },
          { id: "m#", label: "Find a job", hint: "#", text: "", icon: <Hash size={15} />, run: setMode("#"), keep: true },
          { id: "m@", label: "Find a device", hint: "@", text: "", icon: <Cpu size={15} />, run: setMode("@"), keep: true },
        ] : []),
        { id: "m-help", label: "Keyboard shortcuts", hint: "?", text: "", icon: <HelpCircle size={15} />, right: <Keys k={["?"]} />, run: () => d.shortcuts() },
      ];
      const recent = [...sessionItems.slice(0, 3), ...jobItems.slice(0, 3)].map((i, n) => ({ ...i, section: n === 0 ? "Recently opened" : undefined }));
      return [...modes, ...recent];
    }
    const hits = [...match(actions), ...match(sessionItems), ...match(jobItems), ...match(deviceItems)];
    return hits.slice(0, 40);
  }, [mode, rest, actions, jobItems, sessionItems, deviceItems, control, devices, d]);

  useEffect(() => setSel(0), [q]);
  useEffect(() => { list.current?.querySelector(`[data-i="${sel}"]`)?.scrollIntoView({ block: "nearest" }); }, [sel]);

  const choose = (i: Item | undefined) => {
    if (!i) return;
    if (i.keep) { i.run(); return; }
    onClose();
    i.run();
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => Math.min(shown.length - 1, s + 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => Math.max(0, s - 1)); }
    else if (e.key === "Enter") { e.preventDefault(); choose(shown[sel]); }
    else if (e.key === "Escape") { e.preventDefault(); onClose(); }
    else if (e.key === "Backspace" && q.length === 1 && mode) { /* falls through to clear the prefix */ }
  };

  const placeholder = {
    ">": "Type an action or a page",
    "!": "Type a shell command, then Enter",
    "?": "Describe the task for the agent",
    "#": "Search jobs by name, id or agent",
    "@": "Search devices",
    "": control ? "Search sessions, jobs and devices (type > for actions, ! to run, ? to ask an agent)" : "Search pages and actions (type > for actions)",
  }[mode];

  return (
    <div className="fixed inset-0 z-50" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div role="dialog" aria-label="Quick open" onKeyDown={onKey}
        className="drop-in absolute left-1/2 top-[9px] w-[min(680px,calc(100vw-32px))] -translate-x-1/2 overflow-hidden rounded-xl border border-line-strong g-overlay shadow-[var(--shadow)]">
        <div className="flex items-center gap-2 px-3">
          <input ref={input} autoFocus value={q} onChange={(e) => setQ(e.target.value)} placeholder={placeholder} spellCheck={false} aria-label="Quick open"
            className="h-11 min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-faint" />
        </div>
        <div ref={list} className="max-h-[min(440px,60vh)] overflow-auto border-t border-line p-1.5">
          {shown.length === 0 && <p className="px-3 py-6 text-center text-muted">{mode === "!" || mode === "?" ? "Only devices that control the network can start work." : "Nothing matches"}</p>}
          {shown.map((i, n) => (
            <div key={i.id}>
              {i.section && n > 0 && <div className="mx-2 my-1.5 border-t border-line" />}
              <button type="button" data-i={n} onMouseMove={() => setSel(n)} onClick={() => choose(i)}
                className={`flex h-[34px] w-full items-center gap-2.5 rounded-md px-2.5 text-left transition-colors duration-75 ${n === sel ? "bg-active" : ""}`}>
                <span className="flex w-4 shrink-0 justify-center text-muted">{i.icon}</span>
                <span className="min-w-0 truncate">{i.label}</span>
                {i.hint && <span className="shrink-0 truncate text-xs text-faint">{i.hint}</span>}
                <span className="ml-auto flex shrink-0 items-center gap-2 pl-3">
                  {i.section === "Recently opened" && <span className="text-xs text-muted">recently opened</span>}
                  {i.right}
                </span>
              </button>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

/** The bar in every page header that opens quick open. */
export function QuickOpenBar() {
  const d = useDialogs();
  return (
    <button type="button" onClick={() => d.palette()} aria-label="Search (Ctrl K)"
      className="no-drag group flex h-8 w-full max-w-[460px] items-center gap-2 rounded-lg border border-line bg-surface/85 px-3 text-sm text-faint backdrop-blur-md transition-colors hover:border-line-strong hover:text-muted">
      <span className="min-w-0 flex-1 truncate text-left">Search or run anything</span>
      <span className="flex items-center gap-1 text-[11px]"><kbd className="rounded-[4px] border border-line-strong px-1 font-sans">Ctrl</kbd><kbd className="rounded-[4px] border border-line-strong px-1 font-sans">K</kbd></span>
    </button>
  );
}
