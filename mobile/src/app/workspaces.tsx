import { router, useFocusEffect } from "expo-router";
import { useCallback, useState } from "react";
import { RefreshControl, SectionList, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { useStore } from "../store";
import { ago, useTheme } from "../theme";
import type { Workspace, WorkspaceChange } from "../types";
import { Badge, Row, s } from "../ui";

export default function Workspaces() {
  const t = useTheme();
  const insets = useSafeAreaInsets();
  const { api } = useStore();
  const [list, setList] = useState<(Workspace & { data: WorkspaceChange[] })[]>();
  const [error, setError] = useState<string>();
  const [refreshing, setRefreshing] = useState(false);

  const load = useCallback(async () => {
    if (!api) return;
    try {
      const all = await api.workspaces();
      setList(await Promise.all(all.map(async (w) => ({ ...w, data: await api.workspaceChanges(w.name).catch(() => []) }))));
      setError(undefined);
    } catch (e) { setError(String(e)); }
  }, [api]);
  useFocusEffect(useCallback(() => {
    load();
    const id = setInterval(load, 10_000);
    return () => clearInterval(id);
  }, [load]));

  return (
    <SectionList
      style={{ backgroundColor: t.bg }}
      contentContainerStyle={{ flexGrow: 1, paddingBottom: insets.bottom }}
      sections={list ?? []}
      keyExtractor={(c) => c.job_id}
      refreshControl={<RefreshControl refreshing={refreshing} onRefresh={async () => { setRefreshing(true); await load(); setRefreshing(false); }} />}
      ListHeaderComponent={error ? <Text style={{ color: t.red, padding: 16 }}>{error}</Text> : undefined}
      ListEmptyComponent={list ? (
        <View style={{ flex: 1, justifyContent: "center", padding: 32, gap: 8 }}>
          <Text style={{ color: t.text, fontWeight: "600", fontSize: 16, textAlign: "center" }}>No workspaces yet</Text>
          <Text style={{ color: t.muted, textAlign: "center" }}>On your main computer, open Workspaces and pick a folder with your projects. This phone can then work on it.</Text>
        </View>
      ) : undefined}
      renderSectionHeader={({ section: w }) => (
        <View style={{ padding: 16, gap: 2, backgroundColor: t.bg }}>
          <Text style={{ color: t.text, fontWeight: "600", fontSize: 16 }}>{w.name}</Text>
          <Text style={{ color: t.muted, fontSize: 12.5 }}>{w.missing ? "Its folder is gone from the main computer." : w.projects.length ? w.projects.join(", ") : w.path}</Text>
        </View>
      )}
      renderSectionFooter={({ section: w }) => w.data.length ? null : <Text style={{ color: t.faint, paddingHorizontal: 16, paddingBottom: 12, fontSize: 13 }}>No changes from your devices yet.</Text>}
      renderItem={({ item: c }) => (
        <Row onPress={() => router.push({ pathname: "/job/[id]", params: { id: c.job_id } })}>
          <View style={s.line}>
            <Text style={[s.name, { color: t.text, flex: 1 }]} numberOfLines={1}>{c.title}</Text>
            <Badge label={c.applied_ms ? "applied" : "to apply"} />
          </View>
          <Text style={[s.small, { color: t.muted }]}>
            {[c.device, c.finished_ms ? ago(c.finished_ms) : "", `${c.changes.files} file${c.changes.files === 1 ? "" : "s"}`].filter(Boolean).join(" · ")} +{c.changes.insertions} -{c.changes.deletions}
          </Text>
        </Row>
      )}
    />
  );
}
