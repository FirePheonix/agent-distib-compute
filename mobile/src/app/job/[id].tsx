import { Stack, router, useLocalSearchParams } from "expo-router";
import { useEffect, useRef, useState } from "react";
import { Alert, Pressable, ScrollView, Text, View, type ScrollViewInstance, type TextInputInstance } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { ChangesCard } from "../../ChangesCard";
import { placeOf } from "../../workspace";
import { useStore } from "../../store";
import { dur, gb, mono, useTheme } from "../../theme";
import { ACTIVE, type LogChunk } from "../../types";
import { AgentMark, Badge, Button, Dot, KV, jobBadge, jobColor, jobTitle, s } from "../../ui";
import { useKeyboardHeight } from "../../keyboard";
import { TerminalInput } from "../../terminalInput";
import { TerminalView, useThreadLog } from "../../transcript";
import { agentOf, stateLabel, terminalTitle, waitingWhy } from "../../terminals";

const MAX_CHUNKS = 5000;
const FLUSH_MS = 100;

/** Merge by seq: deduped, sorted, capped to the newest MAX_CHUNKS. */
function merge(prev: LogChunk[], incoming: LogChunk[]): LogChunk[] {
  const tail = prev.length ? prev[prev.length - 1].seq : -1;
  let ordered = true;
  for (let i = 0; i < incoming.length; i++) {
    if (incoming[i].seq <= (i ? incoming[i - 1].seq : tail)) { ordered = false; break; }
  }
  let out: LogChunk[];
  if (ordered) {
    out = prev.concat(incoming);
  } else {
    const m = new Map<number, LogChunk>();
    for (const c of prev) m.set(c.seq, c);
    for (const c of incoming) m.set(c.seq, c);
    out = [...m.values()].sort((x, y) => x.seq - y.seq);
  }
  return out.length > MAX_CHUNKS ? out.slice(-MAX_CHUNKS) : out;
}

export default function JobDetail() {
  const { id } = useLocalSearchParams<{ id: string }>();
  const t = useTheme();
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight();
  const field = useRef<TextInputInstance>(null);
  const { jobs, api, onLog, deviceName, upsertJob, devices } = useStore();
  const job = jobs.find((j) => j.id === id);
  const [logs, setLogs] = useState<{ id?: string; list: LogChunk[] }>({ list: [] });
  const isPty = !!job?.spec.pty;
  const { log: termLog } = useThreadLog(id, isPty);
  const chunks = logs.id === id ? logs.list : [];
  const scroller = useRef<ScrollViewInstance>(null);

  // Catch up on stored output, then follow it live. Chunks are collected and
  // merged in batches so a burst of output is one render, not one per chunk.
  useEffect(() => {
    if (!api || !id) return;
    let cancelled = false;
    let pending: LogChunk[] = [];
    let timer: ReturnType<typeof setTimeout> | undefined;
    const flush = () => {
      timer = undefined;
      if (cancelled || pending.length === 0) return;
      const batch = pending;
      pending = [];
      setLogs((prev) => ({ id, list: merge(prev.id === id ? prev.list : [], batch) }));
    };
    const add = (c: LogChunk) => {
      pending.push(c);
      timer ??= setTimeout(flush, FLUSH_MS);
    };
    const off = onLog((jobId, c) => { if (jobId === id) add(c); });
    (async () => {
      let after: number | undefined;
      for (;;) {
        const page = await api.logs(id, after).catch(() => []);
        if (cancelled) return;
        page.forEach(add);
        if (page.length < 5000) break;
        after = page[page.length - 1].seq;
      }
    })();
    return () => { cancelled = true; clearTimeout(timer); off(); };
  }, [api, id, onLog]);

  if (!job) {
    return <View style={{ flex: 1, backgroundColor: t.bg }} />;
  }
  const running = ACTIVE.includes(job.state);
  const time = running
    ? dur(Date.now() - (job.started_ms ?? job.created_ms))
    : job.finished_ms ? dur(job.finished_ms - (job.started_ms ?? job.created_ms)) : "–";
  const ws = job.spec.workspace;
  const devId = job.device_id ?? job.spec.placement?.device;
  const dv = devices.find((d) => d.info.device_id === devId);

  const cancel = async () => {
    try { upsertJob(await api!.cancel(job.id)); } catch (e) { Alert.alert("Could not cancel", String(e)); }
  };
  const rerun = async () => {
    try {
      const j = await api!.submit(job.spec);
      upsertJob(j);
      router.replace({ pathname: "/job/[id]", params: { id: j.id } });
    } catch (e) { Alert.alert("Could not submit", String(e)); }
  };

  if (isPty) {
    const stop = async () => {
      try { upsertJob(await api!.cancel(job.id)); } catch (e) { Alert.alert("Could not stop", String(e)); }
    };
    const again = async () => {
      try {
        const j = await api!.submit(job.spec);
        upsertJob(j);
        router.replace({ pathname: "/job/[id]", params: { id: j.id } });
      } catch (e) { Alert.alert("Could not start", String(e)); }
    };
    return (
      <View style={{ flex: 1, backgroundColor: t.bg, paddingBottom: keyboard }}>
        <Stack.Screen options={{ title: terminalTitle(job) }} />
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10, paddingHorizontal: 14, paddingVertical: 10, borderBottomWidth: 1, borderColor: t.border, backgroundColor: t.panel }}>
          <AgentMark agent={agentOf(job)} size={26} />
          <View style={{ flex: 1 }}>
            <Text numberOfLines={1} style={{ color: t.text, fontWeight: "500" }}>{terminalTitle(job)} on {deviceName(devId)}</Text>
            <View style={s.line}>
              <Dot color={jobColor(job, t)} />
              <Text style={[s.small, { color: t.muted }]} numberOfLines={1}>{stateLabel(job.state)}{ws?.type === "path" ? ` · ${ws.path}` : ""}</Text>
            </View>
          </View>
          {running ? (
            <Pressable onPress={stop} hitSlop={8}><Text style={{ color: t.red, fontWeight: "500" }}>Stop</Text></Pressable>
          ) : job.state !== "queued" ? (
            <Pressable onPress={again} hitSlop={8}><Text style={{ color: t.text, fontWeight: "500" }}>Start again</Text></Pressable>
          ) : null}
        </View>
        {job.state === "queued" ? (
          <View style={{ flex: 1, backgroundColor: t.term, padding: 20, gap: 8, justifyContent: "center" }}>
            <Text style={{ color: t.amber, fontFamily: mono, fontSize: 13 }}>Waiting to start on {dv?.info.name ?? "a device"}</Text>
            <Text style={{ color: t.muted, fontFamily: mono, fontSize: 13 }}>{waitingWhy(job, dv)}</Text>
            <Text style={{ color: t.faint, fontSize: 12, marginTop: 8 }}>It starts by itself once there is room.</Text>
            <View style={{ flexDirection: "row", marginTop: 12 }}><Button title="Cancel" kind="danger" onPress={stop} /></View>
          </View>
        ) : (
          <>
            {job.error ? <Text style={{ color: t.red, padding: 12 }}>{job.error}</Text> : null}
            <TerminalView log={termLog} cols={job.spec.pty?.cols} onTap={() => field.current?.focus()} />
            <View style={{ paddingBottom: insets.bottom, backgroundColor: t.panel }}>
              {api ? <TerminalInput field={field} api={api} jobId={job.id} disabled={job.state !== "running"} /> : null}
            </View>
          </>
        )}
      </View>
    );
  }

  return (
    <View style={{ flex: 1, backgroundColor: t.panel }}>
      <Stack.Screen options={{ title: jobBadge(job) === "shell" || jobBadge(job) === "cmd" ? "Command" : `${jobBadge(job)} agent` }} />
      <ScrollView contentContainerStyle={{ padding: 16, gap: 16 }}>
        <View style={{ gap: 6 }}>
          <Text style={{ color: t.text, fontSize: 17, fontWeight: "600" }}>{jobTitle(job)}</Text>
          <View style={s.line}>
            <Dot color={jobColor(job, t)} />
            <Text style={[s.small, { color: t.muted }]}>{job.state.replace("_", " ")} · {deviceName(job.device_id)}{job.attempt > 1 ? ` · attempt ${job.attempt}` : ""}</Text>
            <Badge label={jobBadge(job)} />
          </View>
          {job.pending_reason ? <Text style={{ color: t.amber }}>{job.pending_reason}</Text> : null}
          {job.error ? <Text style={{ color: t.red }}>{job.error}</Text> : null}
        </View>

        <View style={{ gap: 8 }}>
          <View style={s.line}>
            <Text style={{ color: t.muted, fontWeight: "600", fontSize: 12, flex: 1 }}>Output</Text>
            {running && <Text style={{ color: t.accent, fontSize: 12 }}>live</Text>}
          </View>
          <ScrollView
            ref={scroller}
            nestedScrollEnabled
            onContentSizeChange={() => scroller.current?.scrollToEnd({ animated: false })}
            style={{ maxHeight: 360, minHeight: 120, borderRadius: 8, backgroundColor: t.term, borderWidth: 1, borderColor: t.border }}
            contentContainerStyle={{ padding: 10 }}
          >
            <Text selectable style={{ fontFamily: mono, fontSize: 12, lineHeight: 18, color: t.text2 }}>
              {chunks.length === 0 ? <Text style={{ color: t.faint }}>No output yet.</Text> : null}
              {chunks.map((c) => (
                <Text key={c.seq} style={{ color: c.stream === "stderr" ? t.red : c.stream === "system" ? t.faint : t.text2 }}>
                  {c.data}
                </Text>
              ))}
            </Text>
          </ScrollView>
        </View>

        {running ? null : <ChangesCard job={job} />}

        <KV
          rows={[
            ["Device", deviceName(job.device_id)],
            ["Reserved", `${gb(job.spec.resources.mem_mb)}, ${job.spec.resources.cpu} cpu`],
            ["Peak memory", job.peak_mem_mb != null ? gb(job.peak_mem_mb) : "–"],
            ["Exit code", job.exit_code != null ? String(job.exit_code) : "–"],
            ["Duration", time],
            ["Workspace", placeOf(job.spec)],
            ["Job id", job.id],
          ]}
        />
      </ScrollView>
      <View style={{ flexDirection: "row", gap: 10, padding: 16, paddingBottom: 16 + insets.bottom, borderTopWidth: 1, borderColor: t.border }}>
        <Button title="Run again" onPress={rerun} />
        <Button title="Cancel" kind="danger" onPress={cancel} disabled={!(running || job.state === "queued")} />
      </View>
    </View>
  );
}
