// Small shared building blocks in the Mitochondria/SwiftDL style: grouped lists
// with sticky-looking headers, hairline rows, quiet metadata.
import { useEffect, useState, type ReactNode } from "react";
import { Pressable, StyleSheet, Text, View, type ViewStyle } from "react-native";
import Svg from "react-native-svg";
import { BRAND_TILE, BrandArt, isBrand } from "./brandMarks";
import { useTheme } from "./theme";
import { jobLabel, jobLine, segments, summary, type SegKind } from "./memory";
import type { DeviceView, Job } from "./types";

/** The current time, refreshed every `intervalMs`, so render stays pure. */
export function useNow(intervalMs: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), intervalMs);
    return () => clearInterval(id);
  }, [intervalMs]);
  return now;
}

export function GroupHeader({ title, count, right }: { title: string; count?: number; right?: string }) {
  const t = useTheme();
  return (
    <View style={[s.ghead, { backgroundColor: t.group, borderColor: t.border }]}>
      <Text style={[s.gtitle, { color: t.text2 }]}>{title}</Text>
      {count != null && <Text style={[s.gcount, { color: t.faint }]}>{count}</Text>}
      <View style={{ flex: 1 }} />
      {right ? <Text style={[s.small, { color: t.muted }]}>{right}</Text> : null}
    </View>
  );
}

export function Row({ children, onPress }: { children: ReactNode; onPress?: () => void }) {
  const t = useTheme();
  return (
    <Pressable
      onPress={onPress}
      style={({ pressed }) => [s.row, { borderColor: t.border, backgroundColor: pressed ? t.active : t.panel }]}
    >
      {children}
    </Pressable>
  );
}

export function Badge({ label }: { label: string }) {
  const t = useTheme();
  return (
    <View style={[s.badge, { borderColor: t.border2 }]}>
      <Text style={[s.badgeText, { color: t.muted }]}>{label}</Text>
    </View>
  );
}

/** An agent's own logo (or Ubuntu's) on a small tile; a plain terminal mark when there is none. */
export function AgentMark({ agent, size = 28 }: { agent?: string | null; size?: number }) {
  const t = useTheme();
  const tile = { width: size, height: size, borderRadius: size * 0.26, alignItems: "center", justifyContent: "center" } as const;
  const plain = { backgroundColor: t.btnBg, borderWidth: StyleSheet.hairlineWidth, borderColor: t.border2 };
  if (!isBrand(agent)) {
    return (
      <View style={[tile, plain]}>
        <Text style={{ color: t.text2, fontSize: size * 0.42, fontWeight: "700", fontFamily: "monospace" }}>{agent ? agent[0].toUpperCase() : ">_"}</Text>
      </View>
    );
  }
  const own = BRAND_TILE[agent];
  // Codex's mark carries its own margin.
  const art = size * (agent === "codex" ? 0.96 : 0.62);
  return (
    <View style={[tile, own ? { backgroundColor: own } : plain]}>
      <Svg width={art} height={art} viewBox="0 0 24 24"><BrandArt kind={agent} ink={t.text} /></Svg>
    </View>
  );
}

export function Dot({ color }: { color: string }) {
  return <View style={{ width: 8, height: 8, borderRadius: 4, backgroundColor: color }} />;
}

/** In use (grey) · reserved by jobs (blue) · free (track). */
export function MemBar({ d, style }: { d: DeviceView; style?: ViewStyle }) {
  const t = useTheme();
  const r = d.resources;
  const total = Math.max(r.mem_total_mb, 1);
  const used = Math.max(0, r.mem_total_mb - r.mem_available_mb);
  const resv = Math.min(d.reserved_mb, r.mem_available_mb);
  return (
    <View style={[s.bar, { backgroundColor: t.track }, style]}>
      <View style={{ width: `${(used / total) * 100}%`, backgroundColor: t.used }} />
      <View style={{ width: `${(resv / total) * 100}%`, backgroundColor: t.accent }} />
    </View>
  );
}

/** Where a device's memory goes: other apps, Mitochondria, each job, what is free for Mitochondria, what is kept back. */
export function MemoryBar({ d, jobs }: { d: DeviceView; jobs: Job[] }) {
  const t = useTheme();
  const segs = segments(d, jobs);
  const total = Math.max(d.resources.mem_total_mb, 1);
  const color: Record<SegKind, string> = { other: t.used, mito: t.violet, job: t.accent, free: t.accentSoft, reserve: t.track };
  const live = jobs.filter((j) => typeof j.mem_now_mb === "number");
  return (
    <View style={{ gap: 8 }}>
      <View style={[s.bar, { backgroundColor: t.track, height: 12 }, segs.over ? { borderWidth: 1, borderColor: t.amber } : null]}>
        {segs.items.filter((x) => x.mb > 0).map((x, i) => (
          <View key={i} style={{ width: `${(x.mb / total) * 100}%`, backgroundColor: color[x.kind], marginRight: 1 }} />
        ))}
      </View>
      <View style={{ flexDirection: "row", flexWrap: "wrap", columnGap: 12, rowGap: 4 }}>
        {segs.items.filter((x) => x.mb > 0 || x.kind === "free").map((x, i) => (
          <View key={i} style={{ flexDirection: "row", alignItems: "center", gap: 5 }}>
            <View style={{ width: 8, height: 8, borderRadius: 2, backgroundColor: color[x.kind] }} />
            <Text style={{ color: t.muted, fontSize: 12 }}>{x.label} {Math.round(x.mb)} MB</Text>
          </View>
        ))}
      </View>
      <Text style={{ color: segs.over ? t.amber : t.muted, fontSize: 12.5 }}>{summary(d, segs)}</Text>
      {live.map((j) => (
        <View key={j.id} style={{ flexDirection: "row", justifyContent: "space-between", gap: 10 }}>
          <Text style={{ color: t.text, fontSize: 13, fontWeight: "600" }} numberOfLines={1}>{jobLabel(j)}</Text>
          <Text style={{ color: t.muted, fontSize: 12.5 }}>{jobLine(j)}</Text>
        </View>
      ))}
    </View>
  );
}

export function Button({ title, onPress, kind = "plain", disabled }: { title: string; onPress: () => void; kind?: "plain" | "primary" | "danger"; disabled?: boolean }) {
  const t = useTheme();
  const bg = kind === "primary" ? t.primaryBg : t.btnBg;
  const fg = kind === "primary" ? t.primaryText : kind === "danger" ? t.red : t.text;
  return (
    <Pressable
      disabled={disabled}
      onPress={onPress}
      style={({ pressed }) => [s.btn, { backgroundColor: bg, opacity: disabled ? 0.45 : pressed ? 0.8 : 1 }]}
    >
      <Text style={[s.btnText, { color: fg }]}>{title}</Text>
    </Pressable>
  );
}

export function KV({ rows }: { rows: [string, ReactNode][] }) {
  const t = useTheme();
  return (
    <View style={{ borderTopWidth: StyleSheet.hairlineWidth, borderColor: t.border }}>
      {rows.map(([k, v]) => (
        <View key={k} style={[s.kv, { borderColor: t.border }]}>
          <Text style={[s.kvKey, { color: t.muted }]}>{k}</Text>
          <Text style={[s.kvVal, { color: t.text }]} numberOfLines={2}>{v}</Text>
        </View>
      ))}
    </View>
  );
}

export function deviceState(d: DeviceView) {
  if (!d.online) return "offline";
  if (d.draining) return "draining";
  if (!d.resources.accepting) return "paused";
  return "online";
}

export function jobColor(j: Job, t: ReturnType<typeof useTheme>) {
  switch (j.state) {
    case "running":
    case "assigned":
      return t.green;
    case "orphaned":
      return t.amber;
    case "queued":
    case "cancelled":
      return t.faint;
    case "succeeded":
      return t.green;
    default:
      return t.red;
  }
}

export function jobTitle(j: Job) {
  const k = j.spec.kind;
  if (k.type === "agent") return k.prompt;
  if (k.type === "shell") return k.script;
  return [k.program.split(/[\\/]/).pop(), ...k.args].join(" ");
}

export function jobBadge(j: Job) {
  const k = j.spec.kind;
  return k.type === "agent" ? k.agent : k.type === "shell" ? "shell" : "cmd";
}

export const s = StyleSheet.create({
  ghead: { flexDirection: "row", alignItems: "center", gap: 8, height: 36, paddingHorizontal: 16, borderBottomWidth: StyleSheet.hairlineWidth },
  gtitle: { fontWeight: "500", fontSize: 13 },
  gcount: { fontSize: 13, fontVariant: ["tabular-nums"] },
  row: { minHeight: 60, paddingHorizontal: 16, paddingVertical: 12, borderBottomWidth: StyleSheet.hairlineWidth, gap: 4 },
  name: { fontSize: 15, fontWeight: "500", flexShrink: 1 },
  small: { fontSize: 12, fontVariant: ["tabular-nums"] },
  badge: { borderWidth: 1, borderRadius: 4, paddingHorizontal: 5, height: 18, justifyContent: "center" },
  badgeText: { fontSize: 11, fontWeight: "500" },
  bar: { height: 6, borderRadius: 3, overflow: "hidden", flexDirection: "row" },
  btn: { flex: 1, height: 44, borderRadius: 10, alignItems: "center", justifyContent: "center" },
  btnText: { fontWeight: "500", fontSize: 15 },
  kv: { flexDirection: "row", paddingVertical: 10, borderBottomWidth: StyleSheet.hairlineWidth },
  kvKey: { width: 110, fontSize: 13 },
  kvVal: { flex: 1, fontSize: 13 },
  line: { flexDirection: "row", alignItems: "center", gap: 8 },
});
