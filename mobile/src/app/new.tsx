import { router, useLocalSearchParams } from "expo-router";
import { useEffect, useState } from "react";
import { Alert, Pressable, ScrollView, Text, TextInput, View } from "react-native";
import { useKeyboardHeight } from "../keyboard";
import { INTERVALS, WEEKDAYS, describe, toTiming, type When } from "../scheduleTime";
import { kvGet, kvSet } from "../kv";
import { useStore } from "../store";
import { gb, mono, useTheme } from "../theme";
import type { JobSpec } from "../types";
import { inWorkspace } from "../workspace";
import { Button, deviceState, useNow } from "../ui";

const REPEATS = [
  ["now", "Now"],
  ["once", "Once"],
  ["daily", "Every day"],
  ["weekdays", "Weekdays"],
  ["weekly", "Every week"],
  ["every", "Repeat every"],
] as const;

const ONCE = [
  ["in_an_hour", "In 1 hour"],
  ["tonight", "Tonight"],
  ["tomorrow", "Tomorrow at 09:00"],
  ["on", "Choose a day"],
] as const;

const LAST_WORKSPACE = "last-workspace";
const NONE = "-";

/** Monday first; the numbers are cron's (0 is Sunday). */
const WEEK = [1, 2, 3, 4, 5, 6, 0];

/** Midnight of the day `days` after today. */
const dayFromNow = (now: number, days: number) => {
  const d = new Date(now);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
};

export default function NewJob() {
  const t = useTheme();
  const keyboard = useKeyboardHeight();
  const params = useLocalSearchParams<{ device?: string; when?: string }>();
  const { devices, api, upsertJob } = useStore();
  const online = devices.filter((d) => deviceState(d) === "online");
  const agents = [...new Set(online.flatMap((d) => d.info.agents.map((a) => a.kind)))].sort();

  const [mode, setMode] = useState<"agent" | "command">(agents.length ? "agent" : "command");
  const [agent, setAgent] = useState(agents[0] ?? "claude");
  const [text, setText] = useState("");
  const [repo, setRepo] = useState("");
  const [device, setDevice] = useState<string | undefined>(params.device);
  const [mem, setMem] = useState("");
  const [busy, setBusy] = useState(false);
  const [repeat, setRepeat] = useState<(typeof REPEATS)[number][0]>(params.when === "later" ? "once" : "now");
  const [onceAt, setOnceAt] = useState<(typeof ONCE)[number][0]>("in_an_hour");
  const [day, setDay] = useState(() => dayFromNow(Date.now(), 1));
  const [time, setTime] = useState("09:00");
  const [weekday, setWeekday] = useState(1);
  const [every, setEvery] = useState("1h");
  const now = useNow(10_000);
  const [spaces, setSpaces] = useState<string[]>([]);
  const [ws, setWs] = useState("");

  // The workspace used last, else the first there is.
  useEffect(() => {
    let dead = false;
    (async () => {
      const names = ((await api?.workspaces()) ?? []).filter((w) => !w.missing).map((w) => w.name);
      const last = await kvGet(LAST_WORKSPACE);
      if (dead || !names.length) return;
      setSpaces(names);
      setWs(last === NONE ? "" : last && names.includes(last) ? last : names[0]);
    })().catch(() => { /* the repository field is still there */ });
    return () => { dead = true; };
  }, [api]);

  const when: When | null =
    repeat === "now" ? null
    : repeat === "once" ? (onceAt === "on" ? { type: "on", day: new Date(day), time } : { type: onceAt })
    : repeat === "weekly" ? { type: "weekly", weekday, time }
    : repeat === "every" ? { type: "every", interval: every }
    : { type: repeat, time };
  const preview = when ? toTiming(when, new Date(now)) : null;
  const needsTime = repeat === "daily" || repeat === "weekdays" || repeat === "weekly" || (repeat === "once" && onceAt === "on");

  const field = { color: t.text, backgroundColor: t.panel, borderColor: t.border2, borderWidth: 1, borderRadius: 8, paddingHorizontal: 12, paddingVertical: 10, fontSize: 15 } as const;
  const label = { color: t.muted, fontSize: 12, fontWeight: "600" as const, marginBottom: 6 };
  const chip = (on: boolean) => ({
    paddingHorizontal: 12, height: 32, borderRadius: 16, justifyContent: "center" as const,
    backgroundColor: on ? t.primaryBg : t.btnBg,
  });
  const chipText = (on: boolean) => ({ color: on ? t.primaryText : t.text2, fontWeight: "600" as const });

  const submit = async () => {
    if (!api || !text.trim()) return;
    setBusy(true);
    if (spaces.length) kvSet(LAST_WORKSPACE, ws || NONE).catch(() => {});
    const spec: JobSpec = {
      kind: mode === "agent" ? { type: "agent", agent, prompt: text.trim(), args: [] } : { type: "shell", script: text.trim() },
      resources: { mem_mb: Number(mem) || (mode === "agent" ? 768 : 256), cpu: 1 },
      placement: device ? { device } : {},
      workspace: ws ? inWorkspace(ws) : repo.trim() ? { type: "git", url: repo.trim() } : { type: "isolated" },
      // An agent is not silently started a second time if its device is lost.
      ...(mode === "agent" ? { name: `${agent} agent`, max_retries: 0 } : {}),
    };
    try {
      if (when) {
        // Worked out again now, so "in 1 hour" counts from the tap.
        const timing = toTiming(when, new Date());
        if ("error" in timing) {
          Alert.alert("Could not schedule the job", timing.error);
          return;
        }
        await api.createSchedule({
          name: text.trim().split("\n")[0].slice(0, 60),
          spec,
          ...timing,
          timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || undefined,
        });
        router.dismissTo("/schedules");
        return;
      }
      const job = await api.submit(spec);
      upsertJob(job);
      router.dismiss();
      router.push({ pathname: "/job/[id]", params: { id: job.id } });
    } catch (e) {
      Alert.alert(when ? "Could not schedule the job" : "Could not start the job", String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <View style={{ flex: 1, backgroundColor: t.bg, paddingBottom: keyboard }}>
      <ScrollView contentContainerStyle={{ padding: 16, gap: 18 }} keyboardShouldPersistTaps="handled">
        <View style={{ flexDirection: "row", gap: 8 }}>
          {(["agent", "command"] as const).map((m) => (
            <Pressable key={m} style={chip(mode === m)} onPress={() => setMode(m)}>
              <Text style={chipText(mode === m)}>{m === "agent" ? "Coding agent" : "Command"}</Text>
            </Pressable>
          ))}
        </View>

        {mode === "agent" && (
          <View>
            <Text style={label}>Agent</Text>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {(agents.length ? agents : ["claude"]).map((a) => (
                <Pressable key={a} style={chip(agent === a)} onPress={() => setAgent(a)}>
                  <Text style={chipText(agent === a)}>{a}</Text>
                </Pressable>
              ))}
            </View>
          </View>
        )}

        <View>
          <Text style={label}>{mode === "agent" ? "Prompt" : "Command"}</Text>
          <TextInput
            style={[field, { minHeight: 110, textAlignVertical: "top", fontFamily: mode === "command" ? mono : undefined }]}
            multiline
            autoFocus
            autoCapitalize={mode === "agent" ? "sentences" : "none"}
            autoCorrect={mode === "agent"}
            placeholder={mode === "agent" ? "Fix the failing tests and explain what was wrong" : "cargo test --release"}
            placeholderTextColor={t.faint}
            value={text}
            onChangeText={setText}
          />
        </View>

        {spaces.length > 0 && (
          <View>
            <Text style={label}>Workspace</Text>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {[...spaces, ""].map((w) => (
                <Pressable key={w || NONE} style={chip(ws === w)} onPress={() => setWs(w)}>
                  <Text style={chipText(ws === w)}>{w || "None"}</Text>
                </Pressable>
              ))}
            </View>
          </View>
        )}

        {!ws && (
          <View>
            <Text style={label}>Git repository (optional)</Text>
            <TextInput style={field} autoCapitalize="none" autoCorrect={false} keyboardType="url" placeholder="https://github.com/you/project.git" placeholderTextColor={t.faint} value={repo} onChangeText={setRepo} />
          </View>
        )}

        <View>
          <Text style={label}>Device</Text>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Pressable style={chip(!device)} onPress={() => setDevice(undefined)}>
              <Text style={chipText(!device)}>Automatic</Text>
            </Pressable>
            {online.map((d) => (
              <Pressable key={d.info.device_id} style={chip(device === d.info.device_id)} onPress={() => setDevice(d.info.device_id)}>
                <Text style={chipText(device === d.info.device_id)}>{d.info.name} · {gb(d.schedulable_mb)}</Text>
              </Pressable>
            ))}
          </View>
        </View>

        <View>
          <Text style={label}>Memory to reserve (MB)</Text>
          <TextInput style={field} keyboardType="number-pad" placeholder={mode === "agent" ? "768" : "256"} placeholderTextColor={t.faint} value={mem} onChangeText={setMem} />
        </View>

        <View style={{ gap: 10 }}>
          <View>
            <Text style={label}>When</Text>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {REPEATS.map(([key, title]) => (
                <Pressable key={key} style={chip(repeat === key)} onPress={() => setRepeat(key)}>
                  <Text style={chipText(repeat === key)}>{title}</Text>
                </Pressable>
              ))}
            </View>
          </View>

          {repeat === "once" && (
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {ONCE.map(([key, title]) => (
                <Pressable key={key} style={chip(onceAt === key)} onPress={() => setOnceAt(key)}>
                  <Text style={chipText(onceAt === key)}>{title}</Text>
                </Pressable>
              ))}
            </View>
          )}

          {repeat === "once" && onceAt === "on" && (
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {[0, 1, 2, 3, 4, 5, 6].map((n) => {
                const at = dayFromNow(now, n);
                const d = new Date(at);
                return (
                  <Pressable key={at} style={chip(day === at)} onPress={() => setDay(at)}>
                    <Text style={chipText(day === at)}>{n === 0 ? "Today" : n === 1 ? "Tomorrow" : `${WEEKDAYS[d.getDay()].slice(0, 3)} ${d.getDate()}`}</Text>
                  </Pressable>
                );
              })}
            </View>
          )}

          {repeat === "weekly" && (
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {WEEK.map((n) => (
                <Pressable key={n} style={chip(weekday === n)} onPress={() => setWeekday(n)}>
                  <Text style={chipText(weekday === n)}>{WEEKDAYS[n].slice(0, 3)}</Text>
                </Pressable>
              ))}
            </View>
          )}

          {repeat === "every" && (
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
              {INTERVALS.map((i) => (
                <Pressable key={i} style={chip(every === i)} onPress={() => setEvery(i)}>
                  <Text style={chipText(every === i)}>{i}</Text>
                </Pressable>
              ))}
            </View>
          )}

          {needsTime && (
            <TextInput style={[field, { width: 96 }]} keyboardType="numbers-and-punctuation" maxLength={5} placeholder="HH:MM" placeholderTextColor={t.faint} value={time} onChangeText={setTime} />
          )}

          {preview && (
            <Text style={{ color: "error" in preview ? t.red : t.muted, fontSize: 12.5 }}>
              {"error" in preview ? preview.error : describe(preview)}
            </Text>
          )}
        </View>

        <View style={{ flexDirection: "row" }}>
          <Button
            title={when ? (busy ? "Scheduling…" : "Schedule") : busy ? "Starting…" : "Run"}
            kind="primary"
            onPress={submit}
            disabled={busy || !text.trim() || (preview !== null && "error" in preview)}
          />
        </View>
      </ScrollView>
    </View>
  );
}
