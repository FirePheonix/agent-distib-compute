import { router, useFocusEffect } from "expo-router";
import { useCallback, useRef, useState } from "react";
import { Alert, FlatList, RefreshControl, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { describe } from "../scheduleTime";
import { useStore } from "../store";
import { ago, useTheme } from "../theme";
import type { Schedule } from "../types";
import { AgentMark, Badge, Button, Row, s } from "../ui";

/** "next in 3h": how long until a run that is still to come. */
function until(ms: number, now: number) {
  const d = ms - now;
  if (d < 60_000) return "next in under a minute";
  if (d < 3_600_000) return `next in ${Math.floor(d / 60_000)}m`;
  if (d < 86_400_000) return `next in ${Math.floor(d / 3_600_000)}h`;
  return `next in ${Math.floor(d / 86_400_000)}d`;
}

/** The words for a schedule's timing, with its zone when a cron is read in another than this phone's. */
function timingText(x: Schedule) {
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return x.kind === "cron" && zone && x.timezone !== zone ? `${describe(x)} (${x.timezone})` : describe(x);
}

export default function Schedules() {
  const t = useTheme();
  const insets = useSafeAreaInsets();
  const { api } = useStore();
  const [list, setList] = useState<Schedule[]>();
  const [error, setError] = useState<string>();
  const [open, setOpen] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  // Only the newest request's answer counts, so a slow one can't bring back a deleted row.
  const latest = useRef(0);

  const load = useCallback(async () => {
    if (!api) return;
    const n = ++latest.current;
    try {
      const next = await api.schedules();
      if (n !== latest.current) return;
      setList(next);
      setError(undefined);
    } catch (e) {
      if (n === latest.current) setError(String(e));
    }
    setNow(Date.now());
  }, [api]);

  // Fresh when the screen is shown, then every 15 s while it stays open.
  useFocusEffect(
    useCallback(() => {
      load();
      const id = setInterval(load, 15_000);
      return () => clearInterval(id);
    }, [load]),
  );

  const act = async (what: string, call: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await call();
    } catch (e) {
      Alert.alert(what, String(e));
    }
    await load();
    setBusy(false);
  };

  const remove = (x: Schedule) =>
    Alert.alert("Delete this schedule?", `"${x.name}" won't run again. Jobs it already started are not affected.`, [
      { text: "Cancel", style: "cancel" },
      { text: "Delete", style: "destructive", onPress: () => act("Could not delete", () => api!.deleteSchedule(x.id)) },
    ]);

  return (
    <FlatList
      style={{ backgroundColor: t.bg }}
      contentContainerStyle={{ flexGrow: 1, paddingBottom: insets.bottom }}
      data={list ?? []}
      extraData={`${open} ${busy} ${now}`}
      keyExtractor={(x) => x.id}
      refreshControl={<RefreshControl refreshing={refreshing} onRefresh={async () => { setRefreshing(true); await load(); setRefreshing(false); }} />}
      ListHeaderComponent={error ? <Text style={{ color: t.red, padding: 16 }}>{error}</Text> : undefined}
      ListEmptyComponent={
        list ? (
          <View style={{ flex: 1, justifyContent: "center", padding: 32, gap: 8 }}>
            <Text style={{ color: t.text, fontWeight: "600", fontSize: 16, textAlign: "center" }}>Nothing scheduled</Text>
            <Text style={{ color: t.muted, textAlign: "center" }}>Run a command or a coding agent later, once or on a repeat, like tests every night.</Text>
            <View style={{ flexDirection: "row", marginTop: 8 }}>
              <Button title="Schedule a task" kind="primary" onPress={() => router.push({ pathname: "/new", params: { when: "later" } })} />
            </View>
          </View>
        ) : undefined
      }
      renderItem={({ item: x }) => {
        const k = x.spec.kind;
        const next = x.state === "active" && x.next_fire_ms != null ? until(x.next_fire_ms, now) : x.last_fire_ms ? `last ran ${ago(x.last_fire_ms)}` : "";
        return (
          <View>
            <Row onPress={() => setOpen(open === x.id ? undefined : x.id)}>
              <View style={s.line}>
                <AgentMark agent={k.type === "agent" ? k.agent : undefined} size={22} />
                <Text style={[s.name, { color: t.text, flex: 1 }]} numberOfLines={1}>{x.name}</Text>
                <Badge label={x.state} />
              </View>
              <View style={s.line}>
                <Text style={[s.small, { color: t.muted, flex: 1 }]} numberOfLines={1}>{timingText(x)}</Text>
                {next ? <Text style={[s.small, { color: t.text2 }]}>{next}</Text> : null}
              </View>
              {x.pending_reason ? <Text style={[s.small, { color: t.amber }]}>{x.pending_reason}</Text> : null}
            </Row>
            {open === x.id && (
              <View style={{ flexDirection: "row", gap: 10, padding: 12, backgroundColor: t.group }}>
                <Button title="Run now" disabled={busy} onPress={() => act("Could not run it", () => api!.scheduleAction(x.id, "run-now"))} />
                {x.state === "active" ? (
                  <Button title="Pause" disabled={busy} onPress={() => act("Could not pause", () => api!.scheduleAction(x.id, "pause"))} />
                ) : x.state !== "done" ? (
                  <Button title="Resume" disabled={busy} onPress={() => act("Could not resume", () => api!.scheduleAction(x.id, "resume"))} />
                ) : null}
                <Button title="Delete" kind="danger" disabled={busy} onPress={() => remove(x)} />
              </View>
            )}
          </View>
        );
      }}
    />
  );
}
