import { router, useFocusEffect } from "expo-router";
import { useCallback, useState } from "react";
import { RefreshControl, SectionList, Text, View } from "react-native";
import { Page } from "../../Page";
import { useStore } from "../../store";
import { ago, dur, gb, useTheme } from "../../theme";
import { agentOf } from "../../terminals";
import { ACTIVE, type Job } from "../../types";
import { AgentMark, Badge, Dot, useNow, GroupHeader, Row, jobBadge, jobColor, jobTitle, s } from "../../ui";

function group(j: Job) {
  if (ACTIVE.includes(j.state)) return "running";
  if (j.state === "queued") return "queued";
  if (j.state === "succeeded") return "done";
  return "failed";
}

const ORDER = [
  ["running", "Running"],
  ["queued", "Queued"],
  ["failed", "Failed"],
  ["done", "Succeeded"],
] as const;

export default function Jobs() {
  const t = useTheme();
  const { jobs, api, refresh, deviceName } = useStore();
  const [refreshing, setRefreshing] = useState(false);
  const now = useNow(1000);
  const [scheduled, setScheduled] = useState<number>();
  const [toApply, setToApply] = useState<number>();

  // The number of active schedules, fetched when the tab is shown and on pull; left out if it can't be had.
  const countScheduled = useCallback(async () => {
    const list = await api?.schedules().catch(() => undefined);
    setScheduled(list?.filter((x) => x.state === "active").length);
    const spaces = await api?.workspaces().catch(() => undefined);
    setToApply(spaces?.reduce((n, w) => n + w.waiting, 0));
  }, [api]);
  useFocusEffect(useCallback(() => { countScheduled(); }, [countScheduled]));

  const sections = ORDER.map(([key, title]) => ({ key, title, data: jobs.filter((j) => group(j) === key) })).filter((x) => x.data.length);

  return (
    <Page>
    <SectionList<Job>
      style={{ backgroundColor: "transparent" }}
      sections={sections}
      extraData={now}
      keyExtractor={(j) => j.id}
      stickySectionHeadersEnabled
      refreshControl={
        <RefreshControl refreshing={refreshing} onRefresh={async () => { setRefreshing(true); await Promise.all([refresh().catch(() => {}), countScheduled()]); setRefreshing(false); }} />
      }
      ListHeaderComponent={
        <>
          {([["/workspaces", "Workspaces", toApply ? `${toApply} to apply` : ""], ["/schedules", "Scheduled", scheduled ? `${scheduled} active` : ""]] as const).map(([to, title, note]) => (
            <Row key={to} onPress={() => router.push(to)}>
              <View style={s.line}>
                <Text style={[s.name, { color: t.text, flex: 1 }]}>{title}</Text>
                {note ? <Text style={[s.small, { color: t.muted }]}>{note}</Text> : null}
                <Text style={{ color: t.faint, fontSize: 18 }}>›</Text>
              </View>
            </Row>
          ))}
        </>
      }
      ListEmptyComponent={
        <View style={{ padding: 32, alignItems: "center", gap: 8 }}>
          <Text style={{ color: t.text, fontWeight: "600", fontSize: 16 }}>No jobs yet</Text>
          <Text style={{ color: t.muted, textAlign: "center" }}>Tap + to run a command or a coding agent on one of your devices.</Text>
        </View>
      }
      renderSectionHeader={({ section }) => (
        <GroupHeader
          title={section.title}
          count={section.data.length}
          right={section.key === "running" ? `${gb(section.data.reduce((a: number, j: Job) => a + j.spec.resources.mem_mb, 0))} reserved` : undefined}
        />
      )}
      renderItem={({ item: j }) => {
        const running = ACTIVE.includes(j.state);
        const time = running
          ? dur(now - (j.started_ms ?? j.created_ms))
          : j.finished_ms ? dur(j.finished_ms - (j.started_ms ?? j.created_ms)) : "";
        const sub =
          j.state === "queued" || j.state === "orphaned"
            ? { text: j.pending_reason ?? "", color: t.amber }
            : j.error && j.state !== "cancelled"
              ? { text: j.error, color: t.red }
              : { text: deviceName(j.device_id), color: t.muted };
        return (
          <Row onPress={() => router.push({ pathname: "/job/[id]", params: { id: j.id } })}>
            <View style={s.line}>
              <AgentMark agent={agentOf(j)} size={22} />
              <Dot color={jobColor(j, t)} />
              <Text style={[s.name, { color: t.text }]} numberOfLines={1}>{jobTitle(j)}</Text>
              <Badge label={jobBadge(j)} />
            </View>
            <View style={s.line}>
              <Text style={[s.small, { color: sub.color, flex: 1 }]} numberOfLines={1}>{sub.text}</Text>
              <Text style={[s.small, { color: t.muted }]}>{gb(j.spec.resources.mem_mb)}</Text>
              {time ? <Text style={[s.small, { color: running ? t.text2 : t.muted }]}>{time}</Text> : null}
              <Text style={[s.small, { color: t.faint }]}>{ago(j.created_ms)}</Text>
            </View>
          </Row>
        );
      }}
    />
    </Page>
  );
}
