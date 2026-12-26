// Run with: npm run check
import assert from "node:assert/strict";
import { describe, toTiming, type When } from "./scheduleTime.ts";

// Dates are built from local parts, so this passes in any timezone.
const now = new Date(2026, 11, 26, 14, 30);
const once = (at: Date) => ({ kind: "at", expr: at.toISOString() });

assert.deepEqual(toTiming({ mode: "once", at: "hour" }, now), once(new Date(2026, 11, 26, 15, 30)));
assert.deepEqual(toTiming({ mode: "once", at: "tonight" }, now), once(new Date(2026, 11, 26, 21, 0)));
assert.deepEqual(toTiming({ mode: "once", at: "tonight" }, new Date(2026, 11, 26, 20, 55)), once(new Date(2026, 11, 26, 21, 0)));
// Less than five minutes away, or already gone: tomorrow night.
assert.deepEqual(toTiming({ mode: "once", at: "tonight" }, new Date(2026, 11, 26, 20, 56)), once(new Date(2026, 11, 27, 21, 0)));
assert.deepEqual(toTiming({ mode: "once", at: "tonight" }, new Date(2026, 11, 26, 23, 0)), once(new Date(2026, 11, 27, 21, 0)));
assert.deepEqual(toTiming({ mode: "once", at: "tomorrow" }, new Date(2026, 11, 31, 14, 0)), once(new Date(2027, 0, 1, 9, 0)));
assert.deepEqual(toTiming({ mode: "once", at: "pick", date: "2026-12-27", time: "08:05" }, now), once(new Date(2026, 11, 27, 8, 5)));

const bad: When[] = [
  { mode: "once", at: "pick", date: "2026-12-26", time: "14:00" }, // past
  { mode: "once", at: "pick", date: "2027-02-30", time: "09:00" }, // no such day
  { mode: "once", at: "pick", date: "", time: "09:00" },
  { mode: "daily", time: "" },
  { mode: "weekly", day: 1, time: "24:00" },
];
for (const w of bad) assert.ok("error" in toTiming(w, now), JSON.stringify(w));

assert.deepEqual(toTiming({ mode: "daily", time: "21:00" }, now), { kind: "cron", expr: "0 21 * * *" });
assert.deepEqual(toTiming({ mode: "weekdays", time: "09:00" }, now), { kind: "cron", expr: "0 9 * * 1-5" });
assert.deepEqual(toTiming({ mode: "weekly", day: 0, time: "07:45" }, now), { kind: "cron", expr: "45 7 * * 0" });
assert.deepEqual(toTiming({ mode: "every", interval: "6h" }, now), { kind: "every", expr: "6h" });

const said = (kind: string, expr: string) => describe({ kind, expr });
assert.equal(said("cron", "0 21 * * *"), "Every day at 21:00");
assert.equal(said("cron", "0 9 * * 1-5"), "Weekdays at 09:00");
assert.equal(said("cron", "0 9 * * 1"), "Mondays at 09:00");
assert.equal(said("cron", "*/5 * * * *"), "*/5 * * * *");
assert.equal(said("cron", "0 25 * * *"), "0 25 * * *");
assert.equal(said("every", "6h"), "Every 6 hours");
assert.equal(said("every", "1h"), "Every hour");
assert.equal(said("every", "1h30m"), "Every 1h30m");
assert.equal(said("at", new Date(2026, 11, 27, 21, 0).toISOString()), "Once, 27 Dec at 21:00");

console.log("scheduleTime: ok");
