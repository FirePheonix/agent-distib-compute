// This phone → Agents: install a coding agent into the Linux box (the box
// first, if it isn't there yet), watch it install, then sign it in. Once it's
// in, the rest of the network can send this phone agent jobs.
import { router } from "expo-router";
import { Text, View, type ViewStyle } from "react-native";
import { AGENT_OPTIONS } from "./agents";
import { statusLine, useSetup } from "./setup";
import { active } from "./setupQueue";
import { mono, useTheme } from "./theme";
import type { DeviceView } from "./types";
import { AgentMark, Button } from "./ui";

export function AgentsCard({ me, sharing, card, label }: { me: DeviceView | undefined; sharing: boolean; card: ViewStyle; label: object }) {
  const t = useTheme();
  const { queue, have, signedOut, install, stop } = useSetup();

  return (
    <View style={card}>
      <Text style={label}>Agents</Text>
      <Text style={{ color: t.muted, fontSize: 13, lineHeight: 19, marginBottom: 12 }}>
        Install a coding agent on this phone. Your other devices, and the agents running on them, can then send this phone agent jobs like any computer. It runs inside the Linux box, set up for you.
      </Text>
      {!sharing ? <Text style={{ color: t.amber, fontSize: 13, marginBottom: 10 }}>Turn on sharing above to install agents.</Text> : null}
      <View style={{ gap: 10 }}>
        {AGENT_OPTIONS.map((a) => {
          const installed = have.has(a.kind);
          const out = installed && signedOut.has(a.kind);
          const mineNow = queue.find((i) => i.kind === a.kind);
          return (
            <View key={a.kind} style={{ gap: 8 }}>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
                <AgentMark agent={a.kind} size={34} />
                <View style={{ flex: 1 }}>
                  <Text style={{ color: t.text, fontSize: 15, fontWeight: "600" }}>{a.title}</Text>
                  <Text style={{ color: out ? t.amber : t.muted, fontSize: 12.5 }}>
                    {installed ? (out ? "Installed · not signed in" : "Installed · ready for jobs") : mineNow ? statusLine(mineNow, queue, me) : "Not installed"}
                  </Text>
                </View>
                {out && me ? (
                  <Button kind="primary" title="Sign in" onPress={() => router.push({ pathname: "/signin/[id]", params: { id: me.info.device_id, agent: a.kind } })} />
                ) : !installed ? (
                  mineNow?.phase === "running" ? (
                    <Button title="Stop" onPress={() => stop(a.kind)} />
                  ) : (
                    <Button kind="primary" title={mineNow?.phase === "failed" ? "Try again" : "Install"} disabled={!sharing || !me?.online || (!!mineNow && active(mineNow))} onPress={() => install([a.kind])} />
                  )
                ) : null}
              </View>
              {mineNow && mineNow.lines.length > 0 && mineNow.phase !== "done" ? (
                <View style={{ backgroundColor: t.bg, borderRadius: 8, padding: 8 }}>
                  {mineNow.lines.map((l, i) => (
                    <Text key={i} numberOfLines={1} style={{ color: t.muted, fontSize: 11.5, fontFamily: mono }}>{l}</Text>
                  ))}
                </View>
              ) : null}
              {mineNow?.phase === "failed" && mineNow.error ? <Text style={{ color: t.red, fontSize: 12.5 }}>{mineNow.error}</Text> : null}
            </View>
          );
        })}
      </View>
    </View>
  );
}
