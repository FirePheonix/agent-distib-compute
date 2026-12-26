import { router, useFocusEffect } from "expo-router";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { Pressable, ScrollView, StyleSheet, Switch, Text, View } from "react-native";
import { Page } from "../../Page";
import type { BoxState, WorkerStatus } from "../../../modules/mito-worker";
import { SHARE_DEFAULTS, loadShare, saveShare, startSharing, type ShareSettings } from "../../share";
import { useStore } from "../../store";
import { dur, gb, mono, useTheme } from "../../theme";
import { StorageCard } from "../../storage-card";
import { AgentsCard } from "../../agents-card";
import { AgentMark, Button, Dot, KV, MemoryBar } from "../../ui";
import { MitoWorker } from "../../worker";

const BATTERY_STEPS = [20, 30, 50] as const;

// Memory Mitochondria may use on this phone, in MB; 0 is no limit.
const MEM_STEPS: [string, number][] = [["512 MB", 512], ["1 GB", 1024], ["2 GB", 2048], ["3 GB", 3072], ["Automatic", 0]];

export default function ThisPhone() {
  const t = useTheme();
  const { session, devices, jobs, signOut } = useStore();
  const [settings, setSettings] = useState<ShareSettings>(SHARE_DEFAULTS);
  const [enabled, setEnabled] = useState(() => MitoWorker?.isEnabled() ?? false);
  const [status, setStatus] = useState<WorkerStatus | null>(() => MitoWorker?.status() ?? null);
  const [checks, setChecks] = useState({ notifications: true, battery: true });
  const [showLog, setShowLog] = useState(false);
  const [log, setLog] = useState<string[]>([]);
  const [now, setNow] = useState(() => Date.now());
  // The amount just tapped, shown until the worker reports it back.
  const [picked, setPicked] = useState<number | null>(null);
  const [box, setBox] = useState<BoxState | null>(() => MitoWorker?.boxState() ?? null);
  const [boxMb, setBoxMb] = useState<number | null>(null);

  useEffect(() => {
    loadShare().then(setSettings);
  }, []);

  const poll = useCallback(() => {
    if (!MitoWorker) return;
    setNow(Date.now());
    setEnabled(MitoWorker.isEnabled());
    setStatus(MitoWorker.status());
    setBox(MitoWorker.boxState());
    setChecks({ notifications: MitoWorker.notificationsAllowed(), battery: MitoWorker.batteryUnrestricted() });
    if (showLog) setLog(MitoWorker.logs().slice(-80));
  }, [showLog]);

  // Only poll the native module while this tab is on screen.
  useFocusEffect(
    useCallback(() => {
      const first = setTimeout(poll, 0);
      const id = setInterval(poll, 1500);
      return () => { clearTimeout(first); clearInterval(id); };
    }, [poll]),
  );

  useEffect(() => {
    if (picked === null) return;
    const id = setTimeout(() => setPicked(null), 8000);
    return () => clearTimeout(id);
  }, [picked]);

  const boxInstalled = box?.installed ?? false;
  useEffect(() => {
    if (!boxInstalled) return;
    let live = true;
    MitoWorker?.boxSizeMb().then((mb) => live && setBoxMb(mb)).catch(() => {});
    return () => { live = false; };
  }, [boxInstalled]);

  const name = MitoWorker?.deviceName() ?? "This phone";
  const start = (s: ShareSettings) => { if (session) startSharing(session, s); };
  const toggle = (on: boolean) => {
    if (!MitoWorker) return;
    if (on) {
      if (!MitoWorker.notificationsAllowed()) MitoWorker.requestNotifications();
      start(settings);
    } else {
      MitoWorker.stop();
    }
    setEnabled(on);
    setTimeout(poll, 300);
  };
  const change = (next: ShareSettings) => {
    setSettings(next);
    saveShare(next);
    if (enabled) start(next); // the running worker picks up the change within seconds
  };

  const me = devices.find((d) => d.info.platform === "android" && d.info.name === name);
  // The limit the worker applies now (another device may have changed it), else the one picked here.
  const liveMem = me?.online ? (me.resources.share?.mem_mb ?? 0) : undefined;
  const shownMem = picked ?? liveMem ?? settings.shareMemMb ?? 0;
  const mine = jobs.filter((j) => me?.running_jobs.includes(j.id));
  const card = { backgroundColor: t.panel, borderColor: t.border, borderWidth: StyleSheet.hairlineWidth, borderRadius: 14, padding: 16 } as const;
  const label = { color: t.muted, fontSize: 12, fontWeight: "600" as const, marginBottom: 8 };

  if (!MitoWorker || !MitoWorker.isSupported()) {
    return (
      <Centered title="Sharing isn't available in this build" text="This copy of the app has no worker inside it. Install the APK from the latest Mitochondria release to share this phone." />
    );
  }
  if (!session?.workerToken) {
    return (
      <Centered
        title="Pair again to share this phone"
        text="This phone joined with a controller-only code, so it can run and watch jobs but not take any. On your computer, open Add a device, choose “Mitochondria app (laptop or phone)”, and pair with that code."
        action={<Button title="Pair again" kind="primary" onPress={async () => { await signOut(); router.replace("/pair"); }} />}
      />
    );
  }

  const st = status?.state ?? "stopped";
  const online = me?.online;
  const [title, text, color] = !enabled
    ? ["Not sharing", "Turn sharing on to let your other devices run jobs here.", t.faint]
    : st === "failed"
      ? ["Can't share", status?.error ?? "The worker could not start.", t.red]
      : st === "running" && online
        ? ["Sharing this phone", me && !me.resources.accepting ? me.resources.not_accepting_reason ?? "Paused" : `${me?.running_jobs.length ?? 0} jobs running here`, me && !me.resources.accepting ? t.amber : t.green]
        : ["Connecting…", status?.error ?? `Reaching ${session.url.replace(/^https?:\/\//, "")}`, t.amber];

  return (
    <Page>
    <ScrollView style={{ backgroundColor: "transparent" }} contentContainerStyle={{ padding: 16, gap: 14 }}>
      <View style={[card, { gap: 14 }]}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
          <View style={{ flex: 1, gap: 4 }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
              <Dot color={color} />
              <Text style={{ color: t.text, fontSize: 18, fontWeight: "600" }}>{title}</Text>
            </View>
            <Text style={{ color: t.muted, fontSize: 14, lineHeight: 20 }}>{text}</Text>
          </View>
          <Switch value={enabled} onValueChange={toggle} />
        </View>
        {enabled && me?.online ? (
          <KV
            rows={[
              ["Shows up as", me.info.name],
              ["Free memory", `${gb(me.resources.mem_available_mb)} of ${gb(me.resources.mem_total_mb)}`],
              ["Mitochondria can use now", gb(me.schedulable_mb)],
              ["Battery", me.resources.battery ? `${Math.round(me.resources.battery.percent)}%${me.resources.battery.charging ? ", charging" : ""}` : "–"],
              ["Up for", dur(now - (status?.startedAt || now))],
            ]}
          />
        ) : null}
      </View>

      <View style={card}>
        <Text style={label}>When to take work</Text>
        <Text style={{ color: t.text, fontSize: 15, marginBottom: 10 }}>Stop taking new jobs below</Text>
        <View style={{ flexDirection: "row", gap: 8 }}>
          {BATTERY_STEPS.map((p) => (
            <Pressable
              key={p}
              onPress={() => change({ ...settings, minBattery: p })}
              style={{ flex: 1, height: 40, borderRadius: 10, alignItems: "center", justifyContent: "center", backgroundColor: settings.minBattery === p ? t.primaryBg : t.btnBg }}
            >
              <Text style={{ color: settings.minBattery === p ? t.primaryText : t.text, fontWeight: "600" }}>{p}%</Text>
            </Pressable>
          ))}
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", marginTop: 16 }}>
          <View style={{ flex: 1 }}>
            <Text style={{ color: t.text, fontSize: 15 }}>Only while charging</Text>
            <Text style={{ color: t.muted, fontSize: 13 }}>Running jobs always finish.</Text>
          </View>
          <Switch value={settings.onlyCharging} onValueChange={(v) => change({ ...settings, onlyCharging: v })} />
        </View>
      </View>

      <View style={card}>
        <Text style={label}>Memory for Mitochondria</Text>
        <Text style={{ color: t.muted, fontSize: 13, lineHeight: 19, marginBottom: 10 }}>
          How much memory Mitochondria&apos;s jobs may use together. Pick an amount and it can use all of it whenever the phone has it free, always leaving 768 MB for Android and your apps. Automatic shares what is free and keeps about an eighth of the phone back. Lowering it never stops a job that is already running.
        </Text>
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
          {MEM_STEPS.map(([title, mb]) => (
            <Pressable
              key={mb}
              onPress={() => { setPicked(mb); change({ ...settings, shareMemMb: mb }); }}
              style={{ paddingHorizontal: 14, height: 40, borderRadius: 10, alignItems: "center", justifyContent: "center", backgroundColor: shownMem === mb ? t.primaryBg : t.btnBg }}
            >
              <Text style={{ color: shownMem === mb ? t.primaryText : t.text, fontWeight: "600" }}>{title}</Text>
            </Pressable>
          ))}
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", marginTop: 16 }}>
          <View style={{ flex: 1 }}>
            <Text style={{ color: t.text, fontSize: 15 }}>Let my other devices change this</Text>
            <Text style={{ color: t.muted, fontSize: 13 }}>Your computer can then set this limit for you.</Text>
          </View>
          <Switch value={settings.remoteShare} onValueChange={(v) => change({ ...settings, remoteShare: v })} />
        </View>
        {enabled && me?.online ? (
          <View style={{ marginTop: 16 }}>
            <MemoryBar d={me} jobs={mine} />
          </View>
        ) : null}
      </View>

      {!checks.notifications || !checks.battery ? (
        <View style={[card, { gap: 12 }]}>
          <Text style={[label, { marginBottom: 0 }]}>Keep it running</Text>
          {!checks.battery ? (
            <Fix text="Android may pause Mitochondria to save battery. Let it run in the background." action="Allow" onPress={() => MitoWorker?.requestBatteryUnrestricted()} />
          ) : null}
          {!checks.notifications ? (
            <Fix text="Allow notifications so you can see when this phone is sharing." action="Allow" onPress={() => MitoWorker?.requestNotifications()} />
          ) : null}
        </View>
      ) : null}

      {box?.supported ? <AgentsCard me={me} sharing={enabled} card={card} label={label} /> : null}

      {box?.supported ? (
        <View style={card}>
          <Text style={label}>Linux box</Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 10, marginBottom: 8 }}>
            <AgentMark agent="ubuntu" size={34} />
            <Text style={{ color: t.text, fontSize: 15, flex: 1 }}>{box.installed ? "Ubuntu, installed" : "Run real Linux jobs on this phone"}</Text>
          </View>
          <Text style={{ color: t.muted, fontSize: 13, lineHeight: 19 }}>
            {box.installed
              ? `Ubuntu with apt, npm, python and git. Takes ${boxMb === null ? "…" : `${boxMb} MB`}. Agents, terminals and repository jobs on this phone run in here.`
              : "Ubuntu inside the app, for agents, terminals and repository jobs on this phone (apt, npm, python, git). Installing an agent above sets it up for you. About 30 MB to download and 100 MB on this phone."}
          </Text>
          {box.phase === "downloading" || box.phase === "verifying" || box.phase === "unpacking" ? (
            <View style={{ marginTop: 12, gap: 8 }}>
              <Text style={{ color: t.text, fontSize: 14 }}>
                {box.phase === "downloading"
                  ? `Downloading ${Math.round(box.bytesDone / 1048576)}${box.bytesTotal ? ` of ${Math.round(box.bytesTotal / 1048576)}` : ""} MB`
                  : box.phase === "verifying" ? "Checking the download" : `Unpacking · ${box.files} files`}
              </Text>
              <Button title="Cancel" onPress={() => MitoWorker?.boxCancel()} />
            </View>
          ) : box.phase === "removing" ? (
            <Text style={{ color: t.text, marginTop: 12 }}>Removing…</Text>
          ) : (
            <View style={{ marginTop: 12, gap: 8 }}>
              {box.error ? <Text style={{ color: t.red, fontSize: 13 }}>{box.error}</Text> : null}
              {box.installed ? (
                <Button kind="danger" title="Remove the Linux box" onPress={() => { MitoWorker?.boxRemove(); setBoxMb(null); }} />
              ) : (
                <Button kind="primary" title={box.error ? "Try again" : "Install the Linux box"} onPress={() => MitoWorker?.boxInstall()} />
              )}
            </View>
          )}
        </View>
      ) : null}

      <StorageCard card={card} label={label} />

      <View style={card}>
        <Pressable onPress={() => { setShowLog(!showLog); if (!showLog) setLog(MitoWorker?.logs().slice(-80) ?? []); }}>
          <Text style={{ color: t.accent, fontWeight: "600" }}>{showLog ? "Hide worker log" : "Show worker log"}</Text>
        </Pressable>
        {showLog ? (
          <Text selectable style={{ marginTop: 10, color: t.text2, fontFamily: mono, fontSize: 11, lineHeight: 16 }}>
            {log.length ? log.join("\n") : "Nothing yet."}
          </Text>
        ) : null}
      </View>
    </ScrollView>
    </Page>
  );
}

function Fix({ text, action, onPress }: { text: string; action: string; onPress: () => void }) {
  const t = useTheme();
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
      <Text style={{ flex: 1, color: t.text, fontSize: 14, lineHeight: 20 }}>{text}</Text>
      <View style={{ width: 92 }}>
        <Button title={action} onPress={onPress} />
      </View>
    </View>
  );
}

function Centered({ title, text, action }: { title: string; text: string; action?: ReactNode }) {
  const t = useTheme();
  return (
    <View style={{ flex: 1, backgroundColor: t.bg, padding: 28, justifyContent: "center", gap: 10 }}>
      <Text style={{ color: t.text, fontSize: 18, fontWeight: "600", textAlign: "center" }}>{title}</Text>
      <Text style={{ color: t.muted, fontSize: 14, lineHeight: 21, textAlign: "center" }}>{text}</Text>
      {action ? <View style={{ flexDirection: "row", marginTop: 8 }}>{action}</View> : null}
    </View>
  );
}
