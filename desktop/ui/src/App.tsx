import { useEffect } from "react";
import { DialogProvider, useDialogs } from "./components/dialogs";
import { LayoutProvider, Sidebar, useLayout } from "./components/layout";
import { Toasts } from "./components/Toasts";
import { Cristae } from "./components/Cristae";
import { Tour } from "./components/Tour";
import { networkPressure } from "./lib/pressure";
import { navigate, useRoute, type Page } from "./lib/router";
import { StoreProvider, useStore } from "./lib/store";
import { Onboarding } from "./pages/Onboarding";
import { Home } from "./pages/Home";
import { Sessions } from "./pages/Sessions";
import { Terminals } from "./pages/Terminals";
import { Jobs } from "./pages/Jobs";
import { Devices } from "./pages/Devices";
import { Loom } from "./pages/Loom";
import { Schedules } from "./pages/Schedules";
import { Workspaces } from "./pages/Workspaces";
import { SettingsPage } from "./pages/Settings";

export function App() {
  return (
    <StoreProvider>
      <LayoutProvider>
        <DialogProvider>
          <Root />
          <Toasts />
        </DialogProvider>
      </LayoutProvider>
    </StoreProvider>
  );
}

function Root() {
  const { ready, app } = useStore();
  if (!ready || !app) return <div className="flex h-full items-center justify-center text-faint">Starting Mitochondria</div>;
  if (!app.mode) return <Onboarding />;
  return <Shell />;
}

const GO: Record<string, Page> = { h: "home", s: "sessions", t: "terminals", j: "jobs", d: "devices", l: "loom" };

function Shell() {
  const route = useRoute();
  const { app, devices } = useStore();
  const d = useDialogs();
  const { sidebar } = useLayout();

  // Keep controllers-only pages away from a shares-only computer.
  const page: Page = !app?.can_control && ["sessions", "terminals", "jobs", "devices", "loom", "schedules", "workspaces"].includes(route.page) ? "home" : route.page;

  useEffect(() => {
    let g = 0;
    const on = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.shiftKey && e.key.toLowerCase() === "p") { e.preventDefault(); d.palette(">"); return; }
      if (mod && (e.key.toLowerCase() === "k" || e.key.toLowerCase() === "p")) { e.preventDefault(); d.palette(); return; }
      const el = e.target as HTMLElement;
      if (e.ctrlKey || e.metaKey || e.altKey || d.open || el.matches("input, textarea, select, [contenteditable]") || el.closest(".xterm, .loom")) return;
      const k = e.key.toLowerCase();
      if (Date.now() - g < 900 && GO[k]) { g = 0; navigate(GO[k]); return; }
      if (k === "g") g = Date.now();
      else if (k === "n" && app?.can_control) { e.preventDefault(); d.newSession(); }
      else if (k === "c" && app?.can_control) { e.preventDefault(); d.runCommand(); }
      else if (k === "?") d.shortcuts();
    };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, [d, app?.can_control]);

  return (
    <div className="flex h-full g-shell">
      {sidebar && <Sidebar route={route} />}
      {sidebar && <Tour />}
      <main className={`stage relative isolate flex min-w-0 flex-1 flex-col g-canvas ${sidebar ? "" : "alone"}`}>
        <Cristae pressure={networkPressure(devices)} strength={page === "home" ? "full" : "faint"} />
        {page === "home" && <Home />}
        {page === "sessions" && <Sessions route={route} />}
        {page === "terminals" && <Terminals route={route} />}
        {page === "jobs" && <Jobs route={route} />}
        {page === "devices" && <Devices route={route} />}
        {page === "loom" && <Loom />}
        {page === "schedules" && <Schedules />}
        {page === "workspaces" && <Workspaces />}
        {page === "settings" && <SettingsPage route={route} />}
      </main>
    </div>
  );
}
