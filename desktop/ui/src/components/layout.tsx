import { createPortal } from "react-dom";
import { FolderGit2,
  BookOpen, Cpu, HelpCircle, Home, Keyboard, Layers, ListChecks, LogOut, Moon, PanelLeft, Plus, Settings, Sparkles, SquareTerminal, Smartphone, Sun, Timer, Workflow,
} from "lucide-react";
import { createContext, Fragment, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { isRunning, stripScheme } from "../lib/format";
import { pageStep, startTour } from "../lib/tour";
import { part } from "../lib/anatomy";
import { hrefOf, navigate, type Page, type Route } from "../lib/router";
import { useStore } from "../lib/store";
import { useTheme } from "../lib/theme";
import { useDialogs } from "./dialogs";
import { Avatar, Dot, IconButton } from "./ui";
import { Logo } from "./Logo";
import { Pixel } from "./Pixel";
import { QuickOpenBar } from "./CommandPalette";

// ----- sidebar visibility --------------------------------------------------------

const Layout = createContext<{ sidebar: boolean; toggle: () => void }>({ sidebar: true, toggle: () => {} });
export const useLayout = () => useContext(Layout);

export function LayoutProvider({ children }: { children: ReactNode }) {
  const [sidebar, setSidebar] = useState(() => localStorage.getItem("mito.sidebar") !== "off");
  const toggle = () => setSidebar((v) => { localStorage.setItem("mito.sidebar", v ? "off" : "on"); return !v; });
  useEffect(() => {
    const on = (e: KeyboardEvent) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") { e.preventDefault(); toggle(); } };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, []);
  return <Layout.Provider value={{ sidebar, toggle }}>{children}</Layout.Provider>;
}

// ----- page header (52 px): breadcrumbs, then the page's controls ------------------

export function PageHeader({ crumbs, children }: { crumbs: ReactNode[]; children?: ReactNode }) {
  const { sidebar, toggle } = useLayout();
  const first = typeof crumbs[0] === "string" ? crumbs[0].toLowerCase() : "";
  const cast = first !== "home" ? pageStep(first) : undefined;
  return (
    <header className="drag flex h-[52px] shrink-0 items-center gap-2 g-rule pl-4" style={{ paddingRight: "var(--win-controls, 16px)", ...(sidebar ? {} : { paddingLeft: "var(--mac-inset, 16px)" }) }}>
      {!sidebar && <IconButton label="Show sidebar" onClick={toggle} className="no-drag -ml-1"><PanelLeft size={16} /></IconButton>}
      {/* The page's character rises in as it opens (Home has its own, above the greeting). */}
      {cast && <span key={cast.px} className="page-px"><Pixel name={cast.px} height={20} label={`${part(cast.px).name}: ${part(cast.px).is}`} /></span>}
      <nav aria-label="Breadcrumb" className="flex min-w-0 shrink items-center gap-1.5 text-base">
        {crumbs.map((c, i) => (
          <Fragment key={i}>
            {i > 0 && <span className="text-faint">/</span>}
            <span className={`truncate ${i === crumbs.length - 1 ? "font-medium" : "text-muted"}`}>{c}</span>
          </Fragment>
        ))}
      </nav>
      <div className="flex min-w-[180px] flex-1 justify-center px-3"><QuickOpenBar /></div>
      <div className="no-drag flex shrink-0 items-center gap-2">{children}</div>
    </header>
  );
}

// ----- rail ----------------------------------------------------------------------
// Icons only; a label shows on hover, and the first-run tour explains each one.

const NAV: { page: Page; label: string; icon: ReactNode; control?: boolean }[] = [
  { page: "home", label: "Home", icon: <Home size={17} /> },
  { page: "workspaces", label: "Workspaces", icon: <FolderGit2 size={17} />, control: true },
  { page: "sessions", label: "Sessions", icon: <Layers size={17} />, control: true },
  { page: "terminals", label: "Terminals", icon: <SquareTerminal size={17} />, control: true },
  { page: "jobs", label: "Jobs", icon: <ListChecks size={17} />, control: true },
  { page: "devices", label: "Devices", icon: <Cpu size={17} />, control: true },
  { page: "loom", label: "Loom", icon: <Workflow size={17} />, control: true },
  { page: "schedules", label: "Schedules", icon: <Timer size={17} />, control: true },
];

function RailLink({ href, active, icon, label, count, live, tour }: { href: string; active: boolean; icon: ReactNode; label: string; count?: number | string; live?: boolean; tour?: string }) {
  const [peek, setPeek] = useState<DOMRect | null>(null);
  const timer = useRef<number>(0);
  const step = tour ? pageStep(tour) : undefined;
  const enter = (e: React.MouseEvent<HTMLAnchorElement>) => {
    if (!step) return;
    const el = e.currentTarget;
    window.clearTimeout(timer.current);
    // Rest on an icon for a moment and its character comes out to say what the page is for.
    timer.current = window.setTimeout(() => setPeek(el.getBoundingClientRect()), 900);
  };
  const leave = () => { window.clearTimeout(timer.current); setPeek(null); };
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <a href={href} aria-current={active ? "page" : undefined} aria-label={label} data-tip={peek ? undefined : label} data-tour={tour}
      onMouseEnter={enter} onMouseLeave={leave} onClick={leave}
      className={`rail-btn ${active ? "on" : ""}`}>
      {icon}
      {count != null && count !== 0 && <span className={`rail-badge ${live ? "live" : ""}`}>{count}</span>}
      {peek && step && createPortal(
        <div className="peek-card" role="tooltip" style={{ top: Math.max(12, Math.min(window.innerHeight - 190, peek.top + peek.height / 2 - 70)), left: peek.right + 14 }}>
          <div className="peek-sprite"><Pixel name={step.px} height={44} /></div>
          <div className="min-w-0">
            <div className="text-[14px] font-semibold text-ink">{step.title}</div>
            <div className="mt-1.5 flex flex-wrap gap-1.5">
              {[step.px, ...(step.also ?? [])].map(part).map((p) => <span key={p.px} className="part-tag"><Pixel name={p.px} height={13} still /><b>{p.name}</b> = {p.is}</span>)}
            </div>
            <p className="mt-1 text-[12.5px] leading-relaxed text-muted">{step.text}</p>
          </div>
        </div>,
        document.body,
      )}
    </a>
  );
}

function RailButton({ label, onClick, children, tour, pressed }: { label: string; onClick: () => void; children: ReactNode; tour?: string; pressed?: boolean }) {
  return <button type="button" aria-label={label} data-tip={label} data-tour={tour} aria-pressed={pressed} onClick={onClick} className={`rail-btn ${pressed ? "on" : ""}`}>{children}</button>;
}

export function Sidebar({ route }: { route: Route }) {
  const store = useStore();
  const d = useDialogs();
  const { app, jobs, devices, sessions } = store;
  const { toggle } = useLayout();
  const [theme, setTheme] = useTheme();
  const [menu, setMenu] = useState<"net" | "help" | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const on = (e: MouseEvent) => { if (!wrap.current?.contains(e.target as Node)) setMenu(null); };
    document.addEventListener("mousedown", on);
    return () => document.removeEventListener("mousedown", on);
  }, [menu]);
  if (!app) return null;

  const running = jobs.filter(isRunning).length;
  const online = devices.filter((x) => x.online).length;
  const liveSessions = sessions.filter((s) => s.state === "running").length;
  const signIns = devices.filter((x) => x.online && (x.resources.signed_out?.length ?? 0) > 0).length;
  const counts: Partial<Record<Page, { n: number | string; live?: boolean }>> = {
    sessions: liveSessions ? { n: liveSessions, live: true } : undefined,
    jobs: running ? { n: running, live: true } : undefined,
    devices: signIns ? { n: "!", live: true } : { n: online },
    terminals: jobs.some((j) => j.spec.pty && isRunning(j)) ? { n: jobs.filter((j) => j.spec.pty && isRunning(j)).length, live: true } : undefined,
  };
  const netName = app.mode === "host" ? `${app.name}'s network` : stripScheme(app.url) || "Network";
  const dark = document.documentElement.classList.contains("dark");
  const onStandby = !!store.cluster?.serving_as_standby;
  const health = store.netError ? "red" : onStandby || (app.worker && app.worker.state !== "connected") ? "orange" : "green";

  return (
    <aside ref={wrap} className="rail relative isolate flex h-full w-[60px] shrink-0 flex-col items-center pb-2.5">
      <div className="drag flex h-[52px] w-full shrink-0 items-center justify-center" style={{ marginTop: "var(--mac-rail, 0px)" }}>
        <button type="button" onClick={() => setMenu(menu === "net" ? null : "net")} aria-haspopup="menu" aria-expanded={menu === "net"} aria-label={netName} data-tip={netName} data-tour="network"
          className="no-drag rail-logo relative flex size-9 items-center justify-center rounded-[10px]">
          <Logo size={20} />
          <span className="absolute -bottom-0.5 -right-0.5 flex rounded-full p-[2.5px]" style={{ background: "var(--shell)" }}><Dot tone={health} /></span>
        </button>
      </div>
      {menu === "net" && (
        <div role="menu" className="fade-in absolute left-[58px] top-2 z-50 w-[260px] rounded-lg g-overlay p-1 shadow-[var(--shadow)]">
          <div className="flex items-center gap-2.5 px-2.5 py-2">
            <Avatar name={netName} size={28} />
            <div className="min-w-0 leading-tight">
              <div className="truncate text-base font-semibold">{netName}</div>
              <div className="truncate text-xs text-faint">{app.mode === "host" ? "Hosted here" : "Joined"} · {app.name}</div>
            </div>
          </div>
          <div className="px-2.5 pb-2">
            <div className="flex items-center gap-1.5 text-sm font-medium">
              <Dot tone={health} />
              {store.netError ? "Can't reach the coordinator" : onStandby ? "Running on the standby" : app.mode === "host" ? "Hosting the nucleus" : "Joined"}
            </div>
            {onStandby && !store.netError && <p className="mt-1 text-xs text-muted">The main machine is away. Work carries on here, and goes back when it returns.</p>}
            <div className="mt-0.5 break-all font-mono text-xs text-faint">{app.mode === "host" ? app.lan_address || "this computer" : stripScheme(app.url)}</div>
          </div>
          <hr className="my-1 border-line" />
          {app.is_admin && <MenuItem icon={<Smartphone size={14} />} onClick={() => { setMenu(null); navigate("settings", "network"); }}>Add a device</MenuItem>}
          <MenuItem icon={<Settings size={14} />} onClick={() => { setMenu(null); navigate("settings"); }}>Settings</MenuItem>
          <MenuItem icon={<PanelLeft size={14} />} onClick={() => { setMenu(null); toggle(); }}>Hide the rail<span className="ml-auto text-[11px] text-faint">Ctrl+B</span></MenuItem>
          <MenuItem icon={<LogOut size={14} />} onClick={() => { setMenu(null); navigate("settings", "network"); }}>Leave network</MenuItem>
        </div>
      )}

      {app.can_control && (
        <button type="button" onClick={() => d.newSession()} aria-label="New session (N)" data-tip="New session  N" data-tour="new" className="rail-new mb-3 mt-1">
          <Plus size={17} />
        </button>
      )}

      <nav className="flex flex-col items-center gap-1" aria-label="Pages">
        {NAV.filter((n) => !n.control || app.can_control).map((n) => (
          <RailLink key={n.page} href={hrefOf(n.page)} active={route.page === n.page} icon={n.icon} label={n.label} tour={n.page} count={counts[n.page]?.n} live={counts[n.page]?.live} />
        ))}
      </nav>

      <div className="flex-1" />

      <div className="flex flex-col items-center gap-1">
        <RailButton label="Help" tour="help" pressed={menu === "help"} onClick={() => setMenu(menu === "help" ? null : "help")}><HelpCircle size={17} /></RailButton>
        <RailButton label={dark ? "Light mode" : "Dark mode"} onClick={() => setTheme(dark || theme === "dark" ? "light" : "dark")}>{dark ? <Sun size={17} /> : <Moon size={17} />}</RailButton>
        <RailLink href={hrefOf("settings")} active={route.page === "settings"} icon={<Settings size={17} />} label={app.sharing.paused ? "Settings (sharing paused)" : "Settings"} tour="settings" count={app.sharing.paused ? "II" : undefined} live />
      </div>
      {menu === "help" && (
        <div role="menu" className="fade-in absolute bottom-24 left-[58px] z-50 w-[220px] rounded-lg g-overlay p-1 shadow-[var(--shadow)]">
          <MenuItem icon={<Sparkles size={14} />} onClick={() => { setMenu(null); startTour(); }}>Take the tour</MenuItem>
          <MenuItem icon={<BookOpen size={14} />} onClick={() => { setMenu(null); d.howItWorks(); }}>How it works</MenuItem>
          <MenuItem icon={<Keyboard size={14} />} onClick={() => { setMenu(null); d.shortcuts(); }}>Keyboard shortcuts<span className="ml-auto text-[11px] text-faint">?</span></MenuItem>
        </div>
      )}
    </aside>
  );
}

function MenuItem({ icon, children, onClick }: { icon: ReactNode; children: ReactNode; onClick: () => void }) {
  return <button type="button" role="menuitem" onClick={onClick} className="flex h-8 w-full items-center gap-2.5 rounded-md px-2.5 text-left hover:bg-hover"><span className="text-muted">{icon}</span>{children}</button>;
}

