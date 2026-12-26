import { Pause, Play, Plus, Timer, Trash2, Zap } from "lucide-react";
import { schedules as api } from "../lib/api";
import { ago, jobTitle } from "../lib/format";
import { describe } from "../lib/scheduleTime";
import { useStore } from "../lib/store";
import { useDialogs } from "../components/dialogs";
import { PageHeader } from "../components/layout";
import { Button, Chip, Empty, IconButton, Dot } from "../components/ui";
import type { Job, Schedule } from "../lib/types";

const when = (ms?: number | null) => {
  if (!ms) return "-";
  const d = ms - Date.now();
  if (d < 0) return ago(ms);
  if (d < 3_600_000) return `in ${Math.max(1, Math.round(d / 60_000))}m`;
  if (d < 86_400_000) return `in ${Math.round(d / 3_600_000)}h`;
  return new Date(ms).toLocaleDateString([], { month: "short", day: "numeric" });
};
const TONE = { active: "green", paused: "violet", done: "gray", expired: "orange" } as const;

export function Schedules() {
  const { schedules, toast, fail, app } = useStore();
  const dlg = useDialogs();
  if (!app?.can_control) return null;
  const run = (s: Schedule, what: "pause" | "resume" | "run-now") =>
    api.action(s.id, what).then(() => toast(what === "run-now" ? "Started" : what === "pause" ? "Paused" : "Resumed")).catch(fail);
  const add = <Button variant="primary" onClick={() => dlg.newSchedule()}><Plus size={13} />New schedule</Button>;
  return (
    <>
      <PageHeader crumbs={["Schedules"]}>{add}</PageHeader>
      <div className="min-h-0 flex-1 overflow-auto">
        {schedules.length === 0 ? <Empty icon={<Timer size={18} />} title="No schedules yet" action={add}>Run a command or an agent on a timer, like nightly tests.</Empty> : (
          <>
            <div className="sticky top-0 flex h-8 items-center gap-3 border-b border-line g-head px-4 text-xs font-medium text-faint"><span className="min-w-0 flex-1">Schedule</span><span className="w-44">Timing</span><span className="w-24">Next run</span><span className="w-24">Last run</span><span className="w-20">State</span><span className="w-24" /></div>
            {schedules.map((s) => (
              <div key={s.id} className="flex min-h-11 items-center gap-3 border-b border-line px-4 py-1 hover:bg-hover">
                <div className="min-w-0 flex-1">
                  <div className="truncate font-medium">{s.name}</div>
                  {s.pending_since_ms && s.pending_reason && <div className="text-xs text-warn">Waiting: {s.pending_reason}</div>}
                  <div className="truncate text-xs text-faint">{jobTitle({ spec: s.spec } as Job)}</div>
                </div>
                <span className="w-44"><Chip title={s.expr}>{describe(s)}</Chip></span>
                <span className="w-24 text-muted">{when(s.next_fire_ms)}</span>
                <span className="w-24 text-muted">{s.last_fire_ms ? ago(s.last_fire_ms) : "-"}</span>
                <span className="flex w-20 items-center gap-1.5 text-sm"><Dot tone={TONE[s.state]} />{s.state}</span>
                <span className="flex w-24 justify-end">
                  <IconButton label="Run now" onClick={() => run(s, "run-now")}><Zap size={14} /></IconButton>
                  {s.state === "paused" ? <IconButton label="Resume" onClick={() => run(s, "resume")}><Play size={14} /></IconButton> : <IconButton label="Pause" onClick={() => run(s, "pause")}><Pause size={14} /></IconButton>}
                  <IconButton label="Delete" onClick={() => dlg.confirm({ title: `Delete ${s.name}?`, text: "It stops running. Jobs it already started are kept.", ok: "Delete", onOk: () => api.remove(s.id) })}><Trash2 size={14} /></IconButton>
                </span>
              </div>
            ))}
          </>
        )}
      </div>
    </>
  );
}
