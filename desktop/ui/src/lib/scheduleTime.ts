// How a person picks a time, turned into the coordinator's kind and expr, and
// back into words. No imports, so `npm run check` can run it as it is.

export type Interval = "15m" | "30m" | "1h" | "3h" | "6h" | "12h";

/** `time` is "HH:MM", `date` is "YYYY-MM-DD", `day` is 0 (Sunday) to 6. */
export type When =
  | { mode: "once"; at: "hour" | "tonight" | "tomorrow" }
  | { mode: "once"; at: "pick"; date: string; time: string }
  | { mode: "daily" | "weekdays"; time: string }
  | { mode: "weekly"; day: number; time: string }
  | { mode: "every"; interval: Interval };

export type Timing = { kind: "cron" | "every" | "at"; expr: string };

const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const two = (n: number) => String(n).padStart(2, "0");

function clock(time: string): { h: number; m: number } | null {
  const x = /^(\d{1,2}):(\d{2})$/.exec(time);
  if (!x) return null;
  const h = Number(x[1]);
  const m = Number(x[2]);
  return h < 24 && m < 60 ? { h, m } : null;
}

/** The local moment for a day and a time, or null when there is no such moment. */
function local(date: string, time: string): Date | null {
  const x = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  const t = clock(time);
  if (!x || !t) return null;
  const [y, mo, d] = [Number(x[1]), Number(x[2]) - 1, Number(x[3])];
  const at = new Date(y, mo, d, t.h, t.m);
  // Date rolls 30 Feb over into March, so check nothing moved.
  return at.getFullYear() === y && at.getMonth() === mo && at.getDate() === d && at.getHours() === t.h ? at : null;
}

/** Today (or `days` later) at a whole hour, local time. */
const atHour = (now: Date, days: number, hour: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + days, hour);

export function toTiming(when: When, now: Date): Timing | { error: string } {
  switch (when.mode) {
    case "once": {
      let at: Date | null;
      if (when.at === "pick") at = local(when.date, when.time);
      else if (when.at === "hour") at = new Date(now.getTime() + 3_600_000);
      else if (when.at === "tomorrow") at = atHour(now, 1, 9);
      else {
        const tonight = atHour(now, 0, 21);
        at = tonight.getTime() - now.getTime() < 5 * 60_000 ? atHour(now, 1, 21) : tonight;
      }
      if (!at) return { error: "Choose a day and a time" };
      if (at.getTime() <= now.getTime()) return { error: "That time is in the past" };
      return { kind: "at", expr: at.toISOString() };
    }
    case "every":
      return { kind: "every", expr: when.interval };
    default: {
      const t = clock(when.time);
      if (!t) return { error: "Choose a time" };
      const days = when.mode === "weekly" ? String(when.day) : when.mode === "daily" ? "*" : "1-5";
      return { kind: "cron", expr: `${t.m} ${t.h} * * ${days}` };
    }
  }
}

const UNITS: Record<string, string> = { s: "second", m: "minute", h: "hour", d: "day" };

/** A schedule's rule in words. Anything it can't put simply stays as written. */
export function describe(s: { kind: string; expr: string }): string {
  if (s.kind === "every") {
    const x = /^(\d+)([smhd])$/.exec(s.expr);
    if (!x) return `Every ${s.expr}`;
    const n = Number(x[1]);
    return n === 1 ? `Every ${UNITS[x[2]]}` : `Every ${n} ${UNITS[x[2]]}s`;
  }
  if (s.kind === "at") {
    const at = new Date(s.expr);
    if (Number.isNaN(at.getTime())) return `Once, ${s.expr}`;
    return `Once, ${at.getDate()} ${MONTHS[at.getMonth()]} at ${two(at.getHours())}:${two(at.getMinutes())}`;
  }
  const x = /^(\d{1,2}) (\d{1,2}) \* \* (\*|1-5|[0-7])$/.exec(s.expr.trim());
  const t = x && clock(`${x[2]}:${two(Number(x[1]))}`);
  if (!x || !t) return s.expr;
  const day = x[3] === "*" ? "Every day" : x[3] === "1-5" ? "Weekdays" : `${DAYS[Number(x[3]) % 7]}s`;
  return `${day} at ${two(t.h)}:${two(t.m)}`;
}
