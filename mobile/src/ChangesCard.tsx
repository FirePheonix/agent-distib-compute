// What a finished job changed, and the button that puts it into its
// workspace's folder on the main computer.
import { useEffect, useState } from "react";
import { Alert, ScrollView, Text, View } from "react-native";
import { useStore } from "./store";
import { mono, useTheme } from "./theme";
import type { Job, JobChanges } from "./types";
import { Button, s } from "./ui";
import { workspaceOf } from "./workspace";

/** Enough to review on a phone; the rest is on the computer. */
const MAX_LINES = 600;

export function ChangesCard({ job }: { job: Job }) {
  const t = useTheme();
  const { api } = useStore();
  const [c, setC] = useState<JobChanges>();
  const [applied, setApplied] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const ws = workspaceOf(job.spec);
  const files = job.changes?.files ?? 0;

  useEffect(() => {
    if (!api || !files) return;
    let dead = false;
    api.changes(job.id).then((x) => { if (!dead) setC(x); }).catch(() => { /* the numbers still show */ });
    if (ws) api.workspaceChanges(ws).then((l) => { if (!dead) setApplied(!!l.find((x) => x.job_id === job.id)?.applied_ms); }).catch(() => { if (!dead) setApplied(false); });
    return () => { dead = true; };
  }, [api, job.id, files, ws]);

  if (!job.changes || !files) return null;
  const lines = c && !c.base64 ? c.patch.split("\n") : [];
  const go = async (undo: boolean) => {
    setBusy(true);
    try { await (undo ? api!.undoChanges(job.id) : api!.applyChanges(job.id)); setApplied(!undo); } catch (e) { Alert.alert(undo ? "Could not undo" : "Could not apply", String(e)); }
    setBusy(false);
  };
  return (
    <View style={{ gap: 8 }}>
      <View style={s.line}>
        <Text style={{ color: t.muted, fontWeight: "600", fontSize: 12, flex: 1 }}>Changes</Text>
        <Text style={{ color: t.muted, fontSize: 12 }}>
          {files} file{files === 1 ? "" : "s"} <Text style={{ color: t.green }}>+{job.changes.insertions}</Text> <Text style={{ color: t.red }}>-{job.changes.deletions}</Text>
        </Text>
      </View>
      {lines.length > 0 && (
        <ScrollView nestedScrollEnabled style={{ maxHeight: 360, borderRadius: 8, backgroundColor: t.term, borderWidth: 1, borderColor: t.border }} contentContainerStyle={{ padding: 10 }}>
          <Text selectable style={{ fontFamily: mono, fontSize: 11.5, lineHeight: 17, color: t.text2 }}>
            {lines.slice(0, MAX_LINES).map((l, i) => {
              const head = /^(diff |index |--- |\+\+\+ |new file|deleted file)/.test(l);
              return <Text key={i} style={{ color: head ? t.faint : l[0] === "+" ? t.green : l[0] === "-" ? t.red : l.startsWith("@@") ? t.accent : t.text2 }}>{l}{"\n"}</Text>;
            })}
            {lines.length > MAX_LINES ? <Text style={{ color: t.faint }}>The rest is on your computer.</Text> : null}
          </Text>
        </ScrollView>
      )}
      {ws && applied === true ? (
        <View style={s.line}>
          <Text style={{ color: t.green, fontSize: 13, flex: 1 }}>In {ws} on your main computer.</Text>
          <Button title={busy ? "Undoing…" : "Undo"} disabled={busy} onPress={() => go(true)} />
        </View>
      ) : null}
      {ws && applied === false && !job.changes.too_large ? (
        <View style={{ flexDirection: "row" }}><Button kind="primary" title={busy ? "Applying…" : `Apply to ${ws}`} disabled={busy} onPress={() => go(false)} /></View>
      ) : null}
    </View>
  );
}
