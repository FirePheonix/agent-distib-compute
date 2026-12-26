import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { app as appApi, devices as devApi, jobs as jobApi, schedules as schedApi, sessions as sessApi, SessionsUnsupported } from "./api";
import { errorText } from "./transport";
import type { AppState, Cluster, Device, Job, Schedule, Session } from "./types";

export interface Toast { id: number; text: string; error: boolean }

export interface Store {
  ready: boolean;
  app: AppState | null;
  jobs: Job[];
  devices: Device[];
  cluster: Cluster | null;
  sessions: Session[];
  sessionsUnsupported: boolean;
  schedules: Schedule[];
  netError: string | null;
  autostart: boolean;
  toasts: Toast[];
  setApp: (a: AppState) => void;
  setAutostart: (v: boolean) => void;
  refresh: () => Promise<void>;
  /** Schedules are polled less often than the rest; this fetches them now. */
  reloadSchedules: () => Promise<void>;
  toast: (text: string, error?: boolean) => void;
  fail: (e: unknown) => void;
  dismissToast: (id: number) => void;
  job: (id: string | null | undefined) => Job | undefined;
  device: (id: string | null | undefined) => Device | undefined;
  deviceName: (id: string | null | undefined) => string | undefined;
  myDeviceId: string | undefined;
}

const Ctx = createContext<Store | null>(null);
export const useStore = (): Store => {
  const s = useContext(Ctx);
  if (!s) throw new Error("useStore outside StoreProvider");
  return s;
};

// Replace state only when the data changed, so a quiet poll does not re-render.
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
function keep<T>(set: (f: (prev: T) => T) => void, next: T) {
  set((prev) => (same(prev, next) ? prev : next));
}

export function StoreProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [app, setAppState] = useState<AppState | null>(null);
  const [jobs, setJobs] = useState<Job[]>([]);
  const [devices, setDevices] = useState<Device[]>([]);
  const [cluster, setCluster] = useState<Cluster | null>(null);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [sessionsUnsupported, setUnsupported] = useState(false);
  const [schedules, setSchedules] = useState<Schedule[]>([]);
  const [netError, setNetError] = useState<string | null>(null);
  const [autostart, setAutostart] = useState(false);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const n = useRef(0);
  const busy = useRef(false);
  const ticks = useRef(0);
  const knownAutostart = useRef(false);

  const dismissToast = useCallback((id: number) => setToasts((t) => t.filter((x) => x.id !== id)), []);
  const toast = useCallback((text: string, error = false) => {
    const id = ++n.current;
    setToasts((t) => [...t.slice(-3), { id, text, error }]);
    setTimeout(() => dismissToast(id), error ? 6000 : 3200);
  }, [dismissToast]);
  const fail = useCallback((e: unknown) => toast(errorText(e), true), [toast]);

  const refresh = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    try {
      const a = await appApi.state();
      keep(setAppState, a);
      if (!a.mode) return;
      if (!knownAutostart.current) {
        knownAutostart.current = true;
        appApi.autostartGet().then(setAutostart).catch(() => { /* not supported here */ });
      }
      if (a.can_control) {
        const slow = ticks.current++ % 3 === 0;
        try {
          const [j, d, c] = await Promise.all([jobApi.list(), devApi.list(), devApi.cluster()]);
          keep(setJobs, j.sort((x, y) => y.created_ms - x.created_ms));
          keep(setDevices, d.sort((x, y) => Number(y.online) - Number(x.online) || x.info.name.localeCompare(y.info.name)));
          keep(setCluster, c);
          setNetError(null);
        } catch (e) {
          setNetError(errorText(e));
        }
        if (slow) {
          sessApi.list().then((s) => { setUnsupported(false); keep(setSessions, s); }).catch((e) => {
            if (e instanceof SessionsUnsupported) setUnsupported(true);
          });
          schedApi.list().then((s) => keep(setSchedules, s)).catch(() => { /* shown when the page opens */ });
        }
      }
    } catch (e) {
      console.error(e);
    } finally {
      busy.current = false;
      setReady(true);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const t = setInterval(() => void refresh(), 1500);
    return () => clearInterval(t);
  }, [refresh]);

  const reloadSchedules = useCallback(() => schedApi.list().then((s) => keep(setSchedules, s)).catch(() => { /* the next poll gets them */ }), []);

  const setApp = useCallback((a: AppState) => {
    setAppState(a);
    if (!a.mode) {
      setJobs([]); setDevices([]); setSessions([]); setSchedules([]); setCluster(null);
    }
    ticks.current = 0;
  }, []);

  const value = useMemo<Store>(() => {
    const myDeviceId = app?.worker?.device_id;
    return {
      ready, app, jobs, devices, cluster, sessions, sessionsUnsupported, schedules, netError, autostart, toasts,
      setApp, setAutostart, refresh, reloadSchedules, toast, fail, dismissToast,
      job: (id) => (id ? jobs.find((j) => j.id === id) : undefined),
      device: (id) => (id ? devices.find((d) => d.info.device_id === id) : undefined),
      deviceName: (id) => (id ? devices.find((d) => d.info.device_id === id)?.info.name : undefined),
      myDeviceId,
    };
  }, [ready, app, jobs, devices, cluster, sessions, sessionsUnsupported, schedules, netError, autostart, toasts, setApp, refresh, reloadSchedules, toast, fail, dismissToast]);

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
