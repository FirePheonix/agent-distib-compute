// The first run, as one continuous screen: the logo assembles, then stays on
// and changes with each step while the words underneath slide past. Connect
// to a network, choose what this phone gets (Ubuntu and coding agents), watch
// it install, done. Everything but connecting can be skipped, and an install
// carries on in the app if you leave it.
import { router, useLocalSearchParams } from "expo-router";
import { Check } from "lucide-react-native";
import { useCallback, useEffect, useMemo, useRef, useState, type ComponentRef, type ReactNode } from "react";
import { Alert, Animated, BackHandler, Easing, Image, Keyboard, Linking, Pressable, ScrollView, StyleSheet, Text, TextInput, useWindowDimensions, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { AGENT_OPTIONS, agentOption, type AgentKind } from "../agents";
import { normalizeUrl, pair, verify, type Session } from "../api";
import { Backdrop } from "../Backdrop";
import { Logo } from "../Logo";
import { useReducedMotion } from "../Pixel";
import { usePrefs } from "../prefs";
import { canSetUp, statusLine, useSetup } from "../setup";
import { active, overall, pick, type Choice, type Item, type Kind } from "../setupQueue";
import { loadShare, startSharing } from "../share";
import { useStore } from "../store";
import { mono, useDark, useTheme } from "../theme";
import { AgentMark, Button } from "../ui";
import { MOCK, MitoWorker } from "../worker";

type Step = "hello" | "connect" | "setup" | "install" | "done";
const DOTS: Step[] = ["connect", "setup", "install"];

const LOGO = 168;
const SMALL = 0.36;
const DESKTOP = "https://github.com/FirePheonix/Mitochondria/releases/latest";

export default function Welcome() {
  const { ready, session } = useStore();
  const { ready: prefsReady } = usePrefs();
  const { ready: setupReady } = useSetup();
  const { step } = useLocalSearchParams<{ step?: string }>();
  const t = useTheme();
  if (!ready || !prefsReady || !setupReady) return <View style={{ flex: 1, backgroundColor: t.bg }} />;
  const asked = step === "hello" || step === "connect" || (step === "setup" && canSetUp(session)) ? (step as Step) : null;
  return <Flow start={asked ?? (session ? (canSetUp(session) ? "setup" : "done") : "hello")} />;
}

function Flow({ start }: { start: Step }) {
  const t = useTheme();
  const night = useDark();
  const reduce = useReducedMotion();
  const insets = useSafeAreaInsets();
  const { width, height } = useWindowDimensions();
  const { session, signIn, devices } = useStore();
  const { setWelcoming } = usePrefs();
  const { queue, install } = useSetup();

  // Coming back to an install under way (the app was closed, or Settings): straight to it.
  const [step, setStep] = useState<Step>(() => (start === "setup" && queue.some(active) ? "install" : start));
  const [leaving, setLeaving] = useState(false);
  const isBig = (s: Step) => s === "hello" || s === "done";
  const [hero] = useState(() => new Animated.Value(isBig(step) ? 1 : 0));
  const [sky] = useState(() => new Animated.Value(step === "hello" ? 1 : step === "connect" ? 0.55 : 0));
  const [page] = useState(() => new Animated.Value(1));
  const [dir, setDir] = useState(1);

  const go = useCallback((next: Step, back = false) => {
    Keyboard.dismiss();
    setLeaving(true);
    setDir(back ? -1 : 1);
    const quick = (ms: number) => (reduce ? 0 : ms);
    Animated.parallel([
      Animated.timing(hero, { toValue: next === "hello" || next === "done" ? 1 : 0, duration: quick(680), easing: Easing.bezier(0.6, 0, 0.1, 1), useNativeDriver: true }),
      Animated.timing(sky, { toValue: next === "hello" ? 1 : next === "connect" ? 0.55 : 0, duration: quick(700), useNativeDriver: true }),
    ]).start();
    Animated.timing(page, { toValue: 0, duration: quick(190), easing: Easing.in(Easing.quad), useNativeDriver: true }).start(() => {
      setStep(next);
      setLeaving(false);
      page.setValue(1);
    });
  }, [hero, sky, page, reduce]);

  const finish = useCallback(() => {
    setWelcoming(false);
    if (router.canGoBack()) router.back(); // opened from Settings
    else router.replace("/");
  }, [setWelcoming]);

  // The back button: from connecting to the start; later steps don't undo.
  useEffect(() => {
    const sub = BackHandler.addEventListener("hardwareBackPress", () => {
      if (step === "connect" && !leaving) { go("hello", true); return true; }
      return false;
    });
    return () => sub.remove();
  }, [step, leaving, go]);

  const connected = async (s: Session) => {
    setWelcoming(true); // before the session, so closing the app now comes back here
    await signIn(s);
    go(canSetUp(s) ? "setup" : "done");
  };

  const setUp = async (c: Choice) => {
    if (!session) return;
    if (MitoWorker && !MitoWorker.notificationsAllowed()) MitoWorker.requestNotifications();
    startSharing(session, await loadShare());
    install(c.agents);
    go("install");
  };

  const working = queue.some(active);
  const bigY = insets.top + height * 0.27;
  const smallY = insets.top + 50;
  const skyHeight = Math.min(width * 1.05, 520) + insets.top;
  const others = devices.filter((d) => d.online).length;

  return (
    <View style={{ flex: 1, backgroundColor: t.bg }}>
      <Backdrop faint />
      <Animated.View pointerEvents="none" style={{ position: "absolute", top: 0, left: 0, width, height: skyHeight, opacity: sky }}>
        <Image source={require("../../assets/sky.webp")} resizeMode="cover" style={{ width, height: skyHeight, opacity: night ? 0.45 : 1 }} accessibilityIgnoresInvertColors />
      </Animated.View>

      <Animated.View
        pointerEvents="none"
        style={{
          position: "absolute", left: (width - LOGO) / 2, top: -LOGO / 2,
          transform: [
            { translateY: hero.interpolate({ inputRange: [0, 1], outputRange: [smallY, bigY] }) },
            { scale: hero.interpolate({ inputRange: [0, 1], outputRange: [SMALL, 1] }) },
          ],
        }}
      >
        <Logo size={LOGO} mode={step === "install" && working ? "work" : step === "done" ? "done" : "idle"} />
      </Animated.View>

      <Animated.View
        pointerEvents={leaving ? "none" : "auto"}
        style={{
          flex: 1,
          paddingTop: isBig(step) ? bigY + LOGO / 2 + 34 : smallY + 48,
          opacity: page,
          transform: [{ translateX: page.interpolate({ inputRange: [0, 1], outputRange: [-dir * 26, 0] }) }],
        }}
      >
        {step === "hello" ? (
          <Center
            dir={dir} wait={start === "hello" ? 650 : 0}
            title="Mitochondria" text="Your devices, working as one computer."
            action={<Button title="Get started" kind="primary" onPress={() => go("connect")} />}
          />
        ) : step === "connect" ? (
          <Connect dir={dir} onDone={connected} />
        ) : step === "setup" ? (
          <Choose dir={dir} onGo={setUp} onSkip={() => go("done")} />
        ) : step === "install" ? (
          <Installing dir={dir} onNext={() => go("done")} />
        ) : (
          <Center
            dir={dir} wait={200}
            title="You're in"
            text={working
              ? "This phone is still setting up. Carry on; This phone shows how it's going."
              : others > 1 ? `${others} devices are online, working as one computer.` : "Hand off work from here, and it runs on whichever device has the most room."}
            action={<Button title="Open Mitochondria" kind="primary" onPress={finish} />}
          />
        )}
      </Animated.View>

      <View pointerEvents="none" style={[st.dots, { bottom: insets.bottom + 10 }]}>
        {DOTS.includes(step) ? DOTS.map((d) => <View key={d} style={{ width: d === step ? 18 : 6, height: 6, borderRadius: 3, backgroundColor: d === step ? t.text : t.border2 }} />) : null}
      </View>
    </View>
  );
}

/** Slides in when its step opens, each a beat after the one above it. */
function Rise({ i, dir, wait = 0, children }: { i: number; dir: number; wait?: number; children: ReactNode }) {
  const reduce = useReducedMotion();
  const [v] = useState(() => new Animated.Value(0));
  useEffect(() => {
    const a = Animated.timing(v, { toValue: 1, duration: reduce ? 0 : 460, delay: reduce ? 0 : wait + i * 65, easing: Easing.out(Easing.cubic), useNativeDriver: true });
    a.start();
    return () => a.stop();
  }, [v, i, wait, reduce]);
  return <Animated.View style={{ opacity: v, transform: [{ translateX: v.interpolate({ inputRange: [0, 1], outputRange: [dir * 30, 0] }) }] }}>{children}</Animated.View>;
}

function Center({ title, text, action, dir, wait }: { title: string; text: string; action: ReactNode; dir: number; wait: number }) {
  const t = useTheme();
  const insets = useSafeAreaInsets();
  return (
    <View style={{ flex: 1, paddingHorizontal: 24, paddingBottom: insets.bottom + 34 }}>
      <Rise i={0} dir={dir} wait={wait}><Text style={{ color: t.text, fontSize: 38, fontWeight: "800", letterSpacing: -1.2, textAlign: "center" }}>{title}</Text></Rise>
      <Rise i={1} dir={dir} wait={wait}><Text style={{ color: t.text2, fontSize: 17, lineHeight: 24, textAlign: "center", marginTop: 8, alignSelf: "center", maxWidth: 310 }}>{text}</Text></Rise>
      <View style={{ flex: 1 }} />
      <Rise i={3} dir={dir} wait={wait}><View style={{ flexDirection: "row" }}>{action}</View></Rise>
    </View>
  );
}

/** A step's page: its title, a scrolling middle and its buttons at the bottom. */
function Sheet({ title, text, dir, wait = 0, children, footer, lift = 0 }: { title: string; text: string; dir: number; wait?: number; children: ReactNode; footer?: ReactNode; lift?: number }) {
  const t = useTheme();
  const insets = useSafeAreaInsets();
  const scroll = useRef<ComponentRef<typeof ScrollView>>(null);
  useEffect(() => { if (lift) scroll.current?.scrollToEnd({ animated: true }); }, [lift]);
  return (
    <View style={{ flex: 1 }}>
      <ScrollView ref={scroll} style={{ flex: 1 }} contentContainerStyle={{ paddingHorizontal: 20, paddingBottom: 16 + lift }} keyboardShouldPersistTaps="handled" showsVerticalScrollIndicator={false}>
        <Rise i={0} dir={dir} wait={wait}><Text style={{ color: t.text, fontSize: 27, fontWeight: "800", letterSpacing: -0.7, textAlign: "center" }}>{title}</Text></Rise>
        <Rise i={1} dir={dir} wait={wait}><Text style={{ color: t.text2, fontSize: 15, lineHeight: 21, textAlign: "center", marginTop: 8, marginBottom: 22, alignSelf: "center", maxWidth: 330 }}>{text}</Text></Rise>
        {children}
      </ScrollView>
      {footer ? <View style={{ paddingHorizontal: 20, paddingTop: 10, paddingBottom: insets.bottom + 34 }}><Rise i={6} dir={dir}>{footer}</Rise></View> : null}
    </View>
  );
}

function Connect({ dir, onDone }: { dir: number; onDone: (s: Session) => Promise<void> }) {
  const t = useTheme();
  const [url, setUrl] = useState("");
  const [code, setCode] = useState("");
  const [useToken, setUseToken] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [keyboard, setKeyboard] = useState(0);
  const codeField = useRef<ComponentRef<typeof TextInput>>(null);

  // Room for the keyboard, so the fields and Connect can scroll clear of it.
  useEffect(() => {
    const up = Keyboard.addListener("keyboardDidShow", (e) => setKeyboard(e.endCoordinates.height));
    const down = Keyboard.addListener("keyboardDidHide", () => setKeyboard(0));
    return () => { up.remove(); down.remove(); };
  }, []);

  const connect = async () => {
    setBusy(true);
    setError(null);
    try {
      if (MOCK) {
        await new Promise((r) => setTimeout(r, 700));
        await onDone({ url: normalizeUrl(url), token: "mock", workerToken: "mock", role: "admin" });
      } else if (useToken) {
        // Nothing is spent yet, so make sure the token works before saving it.
        const s = { url: normalizeUrl(url), token: code.trim(), workerToken: code.trim() };
        await verify(s);
        await onDone(s);
      } else {
        // The one-time code is spent: keep the token whatever happens next.
        const s = await pair(url, code);
        await onDone(s);
        verify(s).catch((e) => Alert.alert("Paired, but the check failed", e instanceof Error ? e.message : String(e)));
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  const can = !busy && !!url.trim() && !!code.trim();
  const field = { color: t.text, backgroundColor: t.panel, borderColor: t.border2, borderWidth: 1, borderRadius: 12, paddingHorizontal: 14, paddingVertical: 13, fontSize: 16 } as const;
  const label = { color: t.muted, fontSize: 12, fontWeight: "600" as const, marginBottom: 6 };
  return (
    <Sheet dir={dir} wait={220} lift={keyboard} title="Connect to your computer" text="In Mitochondria on your computer, open Add a device and choose Mitochondria app. Type what it shows.">
      <View style={{ gap: 16 }}>
        <Rise i={2} dir={dir} wait={220}>
          <Text style={label}>Address</Text>
          <TextInput
            style={field} autoCapitalize="none" autoCorrect={false} keyboardType="url" placeholder="192.168.1.20:7070 or 100.x.y.z" placeholderTextColor={t.faint}
            value={url} onChangeText={setUrl} returnKeyType="next" submitBehavior="submit" onSubmitEditing={() => codeField.current?.focus()} accessibilityLabel="Address"
          />
        </Rise>
        <Rise i={3} dir={dir} wait={220}>
          <Text style={label}>{useToken ? "Token" : "Pairing code"}</Text>
          <TextInput
            ref={codeField}
            style={[field, useToken ? null : { fontSize: 26, letterSpacing: 8, fontWeight: "600", textAlign: "center" }]}
            autoCapitalize="none" autoCorrect={false} keyboardType={useToken ? "default" : "number-pad"} maxLength={useToken ? 200 : 7}
            placeholder={useToken ? "paste the admin token" : "123456"} placeholderTextColor={t.faint}
            value={code} onChangeText={setCode} secureTextEntry={useToken} onSubmitEditing={() => { if (can) void connect(); }} accessibilityLabel={useToken ? "Token" : "Pairing code"}
          />
        </Rise>
        {error ? <Text style={{ color: t.red, textAlign: "center", lineHeight: 20 }}>{error}</Text> : null}
        <Rise i={4} dir={dir} wait={220}><View style={{ flexDirection: "row" }}><Button title={busy ? "Connecting…" : "Connect"} kind="primary" onPress={connect} disabled={!can} /></View></Rise>
        <Rise i={5} dir={dir} wait={220}>
          <View style={{ flexDirection: "row", justifyContent: "center", gap: 22 }}>
            <TextLink title={useToken ? "Use a pairing code" : "Use a token"} onPress={() => { setUseToken(!useToken); setCode(""); }} />
            <TextLink title="Get the computer app" onPress={() => Linking.openURL(DESKTOP)} />
          </View>
        </Rise>
      </View>
    </Sheet>
  );
}

function TextLink({ title, onPress }: { title: string; onPress: () => void }) {
  const t = useTheme();
  return <Pressable onPress={onPress} hitSlop={10} accessibilityRole="button"><Text style={{ color: t.muted, fontSize: 14, fontWeight: "600", textAlign: "center" }}>{title}</Text></Pressable>;
}

const UBUNTU = { title: "Ubuntu", sub: "Linux inside the app, with apt. About 30 MB to download." };
const MAKER: Record<AgentKind, string> = { claude: "Anthropic's coding agent", codex: "OpenAI's coding agent", gemini: "Google's coding agent", opencode: "Open source, any model" };

function Choose({ dir, onGo, onSkip }: { dir: number; onGo: (c: Choice) => Promise<void>; onSkip: () => void }) {
  const t = useTheme();
  const { have } = useSetup();
  const [boxThere] = useState(() => MitoWorker?.boxState().installed ?? false);
  const [c, setC] = useState<Choice>({ box: true, agents: have.has("claude") ? [] : ["claude"] });
  const [busy, setBusy] = useState(false);
  // Ubuntu can't be unchosen here once it's installed; This phone removes it.
  const tap = (k: Kind) => { if (k !== "box" || !boxThere) setC((cur) => pick(cur, k)); };
  const agents = c.agents.filter((k) => !have.has(k));
  const nothing = !agents.length && (boxThere || !c.box);
  return (
    <Sheet
      dir={dir} title="Put this phone to work" text="Give it Ubuntu and a coding agent, and your other devices can send it jobs like any computer."
      footer={
        <View style={{ gap: 14 }}>
          <Text style={{ color: t.muted, fontSize: 12.5, lineHeight: 17, textAlign: "center" }}>This turns on sharing for this phone. It takes no new work when the battery is low. Best on Wi-Fi.</Text>
          <View style={{ flexDirection: "row" }}>
            <Button title={busy ? "Starting…" : "Set up this phone"} kind="primary" disabled={busy || nothing} onPress={() => { setBusy(true); void onGo({ box: c.box, agents }); }} />
          </View>
          <TextLink title="Not now" onPress={onSkip} />
        </View>
      }
    >
      <View style={{ gap: 10 }}>
        <Rise i={2} dir={dir}><Choice1 on={c.box || boxThere} title={UBUNTU.title} sub={boxThere ? "Installed" : UBUNTU.sub} mark={<AgentMark agent="ubuntu" size={34} />} onPress={() => tap("box")} fixed={boxThere} /></Rise>
        {AGENT_OPTIONS.map((a, i) => {
          const there = have.has(a.kind);
          return (
            <Rise key={a.kind} i={3 + i} dir={dir}>
              <Choice1 on={there || c.agents.includes(a.kind)} title={a.title} sub={there ? "Installed" : MAKER[a.kind]} mark={<AgentMark agent={a.kind} size={34} />} onPress={() => tap(a.kind)} fixed={there} />
            </Rise>
          );
        })}
      </View>
    </Sheet>
  );
}

function Choice1({ on, title, sub, mark, onPress, fixed }: { on: boolean; title: string; sub: string; mark: ReactNode; onPress: () => void; fixed: boolean }) {
  const t = useTheme();
  const [v] = useState(() => new Animated.Value(on ? 1 : 0));
  useEffect(() => { Animated.spring(v, { toValue: on ? 1 : 0, stiffness: 320, damping: 22, mass: 0.8, useNativeDriver: true }).start(); }, [on, v]);
  return (
    <Pressable
      onPress={onPress} disabled={fixed} accessibilityRole="checkbox" accessibilityState={{ checked: on, disabled: fixed }} accessibilityLabel={title}
      style={({ pressed }) => [st.row, { backgroundColor: t.panel, borderColor: on ? t.text : t.border2, opacity: fixed ? 0.6 : pressed ? 0.85 : 1 }]}
    >
      {mark}
      <View style={{ flex: 1 }}>
        <Text style={{ color: t.text, fontSize: 16, fontWeight: "600" }}>{title}</Text>
        <Text style={{ color: t.muted, fontSize: 13, lineHeight: 18 }}>{sub}</Text>
      </View>
      <View style={[st.tick, { borderColor: on ? t.text : t.border2 }]}>
        <Animated.View style={[StyleSheet.absoluteFill, st.tickIn, { backgroundColor: t.primaryBg, opacity: v, transform: [{ scale: v }] }]}><Check size={14} color={t.primaryText} strokeWidth={3} /></Animated.View>
      </View>
    </Pressable>
  );
}

function Installing({ dir, onNext }: { dir: number; onNext: () => void }) {
  const t = useTheme();
  const { queue, box, me, install, have, signedOut } = useSetup();
  const [awake, setAwake] = useState(() => MitoWorker?.batteryUnrestricted() ?? true);
  useEffect(() => {
    if (awake) return;
    const id = setInterval(() => setAwake(MitoWorker?.batteryUnrestricted() ?? true), 1200);
    return () => clearInterval(id);
  }, [awake]);

  const working = queue.some(active);
  const failed = queue.some((i) => i.phase === "failed");
  const toSignIn = queue.filter((i) => i.phase === "done" && signedOut.has(i.kind) && have.has(i.kind));
  const [title, text] = working
    ? ["Setting up this phone", "A few minutes in all. You can go on and use the app while it finishes."]
    : failed ? ["Not everything went in", "Try again here, or later in This phone."]
      : toSignIn.length ? ["Installed", "Sign in, and it's ready for jobs."]
        : ["This phone is ready", "Your other devices can send it work now."];
  return (
    <Sheet
      dir={dir} title={title} text={text}
      footer={<View style={{ flexDirection: "row" }}><Button title={working ? "Carry on in the background" : toSignIn.length ? "Sign in later" : "Continue"} kind={working || toSignIn.length ? "plain" : "primary"} onPress={onNext} /></View>}
    >
      <Rise i={2} dir={dir}><Progress value={overall(queue, box)} /></Rise>
      <View style={{ gap: 10, marginTop: 18 }}>
        {queue.map((i, n) => (
          <Rise key={i.kind} i={3 + n} dir={dir}>
            <InstallRow
              item={i} sub={signedOut.has(i.kind) && have.has(i.kind) && i.phase === "done" ? "Installed · not signed in" : statusLine(i, queue, me, box)}
              action={
                i.phase === "failed" ? <Small title="Try again" onPress={() => install(i.kind === "box" ? [] : [i.kind])} />
                  : toSignIn.includes(i) && me ? <Small title="Sign in" primary onPress={() => router.push({ pathname: "/signin/[id]", params: { id: me.info.device_id, agent: i.kind } })} />
                    : null
              }
            />
          </Rise>
        ))}
        {!awake ? (
          <Rise i={4 + queue.length} dir={dir}>
            <View style={[st.row, { backgroundColor: t.panel, borderColor: t.border }]}>
              <Text style={{ flex: 1, color: t.text2, fontSize: 13.5, lineHeight: 19 }}>Android may pause this when the screen is off. Let it run in the background.</Text>
              <Small title="Allow" onPress={() => MitoWorker?.requestBatteryUnrestricted()} />
            </View>
          </Rise>
        ) : null}
      </View>
    </Sheet>
  );
}

function InstallRow({ item, sub, action }: { item: Item; sub: string; action: ReactNode }) {
  const t = useTheme();
  const agent = agentOption(item.kind);
  const last = item.phase === "running" ? item.lines.at(-1)?.replace(/^== /, "") : undefined;
  const now = active(item) && item.phase !== "waiting";
  return (
    <View style={[st.row, { backgroundColor: t.panel, borderColor: now ? t.border2 : t.border, opacity: item.phase === "waiting" ? 0.6 : 1 }]}>
      <AgentMark agent={agent?.kind ?? "ubuntu"} size={34} />
      <View style={{ flex: 1 }}>
        <Text style={{ color: t.text, fontSize: 16, fontWeight: "600" }}>{agent?.title ?? UBUNTU.title}</Text>
        <Text style={{ color: item.phase === "failed" ? t.red : t.muted, fontSize: 13, lineHeight: 18 }}>{item.error && item.phase === "failed" ? item.error : sub}</Text>
        {last ? <Text numberOfLines={1} style={{ color: t.faint, fontSize: 11, fontFamily: mono, marginTop: 2 }}>{last}</Text> : null}
      </View>
      {action ?? (item.phase === "done" ? <Done /> : now ? <Pulse /> : null)}
    </View>
  );
}

function Small({ title, onPress, primary }: { title: string; onPress: () => void; primary?: boolean }) {
  const t = useTheme();
  return (
    <Pressable onPress={onPress} hitSlop={6} accessibilityRole="button" style={({ pressed }) => [st.small, { backgroundColor: primary ? t.primaryBg : t.btnBg, opacity: pressed ? 0.8 : 1 }]}>
      <Text style={{ color: primary ? t.primaryText : t.text, fontWeight: "600", fontSize: 13.5 }}>{title}</Text>
    </Pressable>
  );
}

/** A tick that pops in. */
function Done() {
  const t = useTheme();
  const [v] = useState(() => new Animated.Value(0));
  useEffect(() => { Animated.spring(v, { toValue: 1, stiffness: 260, damping: 14, mass: 0.8, useNativeDriver: true }).start(); }, [v]);
  return <Animated.View style={{ transform: [{ scale: v }] }}><Check size={20} color={t.green} strokeWidth={2.6} /></Animated.View>;
}

function Pulse() {
  const t = useTheme();
  const reduce = useReducedMotion();
  const [v] = useState(() => new Animated.Value(1));
  useEffect(() => {
    if (reduce) return;
    const to = (toValue: number) => Animated.timing(v, { toValue, duration: 650, easing: Easing.inOut(Easing.sin), useNativeDriver: true });
    const a = Animated.loop(Animated.sequence([to(0.25), to(1)]));
    a.start();
    return () => a.stop();
  }, [v, reduce]);
  return <Animated.View style={{ width: 9, height: 9, borderRadius: 5, marginRight: 6, backgroundColor: t.ember, opacity: v }} />;
}

function Progress({ value }: { value: number }) {
  const t = useTheme();
  const [v] = useState(() => new Animated.Value(value));
  useEffect(() => {
    const a = Animated.timing(v, { toValue: value, duration: 700, easing: Easing.out(Easing.cubic), useNativeDriver: true });
    a.start();
    return () => a.stop();
  }, [v, value]);
  const now = useMemo(() => ({ min: 0, max: 100, now: Math.round(value * 100) }), [value]);
  return (
    <View style={{ height: 6, borderRadius: 3, overflow: "hidden", backgroundColor: t.track }} accessibilityRole="progressbar" accessibilityValue={now}>
      <Animated.View style={{ flex: 1, borderRadius: 3, backgroundColor: value >= 1 ? t.green : t.ember, transformOrigin: "left", transform: [{ scaleX: v }] }} />
    </View>
  );
}

const st = StyleSheet.create({
  dots: { position: "absolute", left: 0, right: 0, flexDirection: "row", justifyContent: "center", gap: 6 },
  row: { flexDirection: "row", alignItems: "center", gap: 12, borderWidth: 1, borderRadius: 16, paddingHorizontal: 14, paddingVertical: 12, minHeight: 64 },
  tick: { width: 24, height: 24, borderRadius: 12, borderWidth: 1.5, overflow: "hidden" },
  tickIn: { alignItems: "center", justifyContent: "center", borderRadius: 12 },
  small: { height: 34, paddingHorizontal: 14, borderRadius: 10, alignItems: "center", justifyContent: "center" },
});
