// How a person picks when a job runs, turned into the coordinator's schedule
// timing, and back into words. Times are the device's own timezone, 24-hour.

/** What was picked. `time` is "HH:MM"; `day` is any moment on the chosen day; `weekday` 0 is Sunday. */
export type When =
  | { type: "in_an_hour" }
  | { type: "tonight" }
  | { type: "tomorrow" }
  | { type: "on"; day: Date; time: string }
  | { type: "daily"; time: string }
  | { type: "weekdays"; time: string }
  | { type: "weekly"; weekday: number; time: string }
  | { type: "every"; interval: string };

export type Timing = { kind: "cron" | "every" | "at"; expr: string };

/** The choices for "Repeat every". */
export const INTERVALS = ["15m", "30m", "1h", "3h", "6h", "12h"];

export const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
export const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const BAD_TIME = "Enter a time like 09:00.";
const PAST = "That time has already passed.";

const two = (n: number) => String(n).padStart(2, "0");
const clock = (hour: number, minute: number) => `${two(hour)}:${two(minute)}`;

function parseTime(text: string): { hour: number; minute: number } | null {
  const m = /^\s*(\d{1,2}):(\d{2})\s*$/.exec(text);
  if (!m) return null;
  const hour = Number(m[1]);
  const minute = Number(m[2]);
  return hour < 24 && minute < 60 ? { hour, minute } : null;
}

/** A local time on the day `days` after `from`'s. */
const dayAt = (from: Date, days: number, hour: number, minute = 0) =>
  new Date(from.getFullYear(), from.getMonth(), from.getDate() + days, hour, minute);

const once = (d: Date): Timing => ({ kind: "at", expr: d.toISOString() });

export function toTiming(when: When, now: Date): Timing | { error: string } {
  switch (when.type) {
    case "in_an_hour":
      return once(new Date(now.getTime() + 3_600_000));
    case "tonight": {
      const today = dayAt(now, 0, 21);
      return once(today.getTime() - now.getTime() < 5 * 60_000 ? dayAt(now, 1, 21) : today);
    }
    case "tomorrow":
      return once(dayAt(now, 1, 9));
    case "on": {
      const time = parseTime(when.time);
      if (!time) return { error: BAD_TIME };
      if (Number.isNaN(when.day.getTime())) return { error: "Choose a day." };
      const at = dayAt(when.day, 0, time.hour, time.minute);
      return at.getTime() > now.getTime() ? once(at) : { error: PAST };
    }
    case "daily":
    case "weekdays":
    case "weekly": {
      const time = parseTime(when.time);
      if (!time) return { error: BAD_TIME };
      const days = when.type === "daily" ? "*" : when.type === "weekdays" ? "1-5" : String(when.weekday);
      return { kind: "cron", expr: `${time.minute} ${time.hour} * * ${days}` };
    }
    case "every":
      return { kind: "every", expr: when.interval };
  }
}

/** A schedule's timing in words; an expression it can't put into words stays as it is. */
export function describe(s: { kind: string; expr: string }): string {
  if (s.kind === "at") {
    const d = new Date(s.expr);
    if (Number.isNaN(d.getTime())) return s.expr;
    return `Once, ${d.getDate()} ${MONTHS[d.getMonth()]} at ${clock(d.getHours(), d.getMinutes())}`;
  }
  if (s.kind === "every") {
    const m = /^(\d+)([mhd])$/.exec(s.expr);
    if (!m) return `Every ${s.expr}`;
    const n = Number(m[1]);
    const unit = m[2] === "m" ? "minute" : m[2] === "h" ? "hour" : "day";
    return n === 1 ? `Every ${unit}` : `Every ${n} ${unit}s`;
  }
  const m = /^\s*(\d{1,2})\s+(\d{1,2})\s+\*\s+\*\s+(\*|1-5|[0-7])\s*$/.exec(s.expr);
  if (!m) return s.expr;
  const minute = Number(m[1]);
  const hour = Number(m[2]);
  if (hour > 23 || minute > 59) return s.expr;
  const at = `at ${clock(hour, minute)}`;
  if (m[3] === "*") return `Every day ${at}`;
  if (m[3] === "1-5") return `Weekdays ${at}`;
  return `${WEEKDAYS[Number(m[3]) % 7]}s ${at}`;
}
