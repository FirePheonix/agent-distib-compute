import { useCallback, useEffect, useState } from "react";

export type Page = "home" | "sessions" | "terminals" | "jobs" | "devices" | "loom" | "schedules" | "workspaces" | "settings";
const PAGES: Page[] = ["home", "sessions", "terminals", "jobs", "devices", "loom", "schedules", "workspaces", "settings"];

export interface Route {
  page: Page;
  /** The selected item (job, session, device) or the settings tab. */
  id: string | null;
  /** The item is open as a full page instead of the side panel. */
  full: boolean;
}

// Hash routes work the same from app://mito/, Tauri and a plain file server.
const parse = (): Route => {
  const parts = window.location.hash.replace(/^#\/?/, "").split("?")[0].split("/").filter(Boolean).map(decodeURIComponent);
  const page = (PAGES as string[]).includes(parts[0]) ? (parts[0] as Page) : "home";
  return { page, id: parts[1] ?? null, full: parts[2] === "full" };
};

export const hrefOf = (page: Page, id?: string | null, full?: boolean) =>
  `#/${page}${id ? `/${encodeURIComponent(id)}${full ? "/full" : ""}` : ""}`;

export const navigate = (page: Page, id?: string | null, full?: boolean) => {
  // Keep ?mock and friends in the query string.
  const next = hrefOf(page, id, full);
  if (window.location.hash !== next) window.location.hash = next;
};

export function useRoute(): Route {
  const [route, setRoute] = useState<Route>(parse);
  useEffect(() => {
    const on = () => setRoute(parse());
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return route;
}

export function useNavigate() {
  return useCallback(navigate, []);
}
