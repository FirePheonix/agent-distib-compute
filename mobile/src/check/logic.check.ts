// Run with: npm run check
import assert from "node:assert/strict";
import { PARTS, SCENES, part, sceneVideo } from "../anatomy.ts";
import { mix, parse } from "../color.ts";
import { cristae } from "../cristae.ts";
import { AGENT_OPTIONS, NODE_SHA256, agentOption, installScript } from "../agents.ts";
import { TERMINAL_KEYS, cleanPaste, lineParts } from "../terminalKeys.ts";
import { keptMb, segments, SHARE_FLOOR_MB, summary } from "../memory.ts";
import { deviceCode, needsSignIn, signInLink, signInScript } from "../signin.ts";
import { fitFontSize } from "../termfit.ts";
import { describe, toTiming, type When } from "../scheduleTime.ts";
import { agentPrompt } from "../agentPrompt.ts";
import { SLABS } from "../logoPaths.ts";
import { begin, nextStep, overall, patch, pending, pick, resume, type Env, type Item } from "../setupQueue.ts";
import { SPRITES } from "../sprites.ts";
import { TAB_PARTS, TOUR_STEPS, readThemePref, tourDue, tourSteps, type Tab } from "../tour.ts";

// The logo: four slabs, each a closed path of its own.
assert.equal(SLABS.length, 4);
for (const d of SLABS) assert.ok(/^M[^M]+Z$/.test(d));

// Setting the phone up: Ubuntu first, then one agent at a time.
{
  const env: Env = { boxInstalled: false, boxPhase: "idle", boxError: null, boxIdlePolls: 0, boxReady: false, have: new Set() };
  // Agents need Ubuntu, so choosing one chooses it, and dropping it drops them.
  assert.deepEqual(pick({ box: false, agents: [] }, "claude"), { box: true, agents: ["claude"] });
  assert.deepEqual(pick({ box: true, agents: ["claude"] }, "claude"), { box: true, agents: [] });
  assert.deepEqual(pick({ box: true, agents: ["claude", "codex"] }, "box"), { box: false, agents: [] });

  let q: Item[] = begin([], ["claude", "codex"], false);
  assert.deepEqual(q.map((i) => i.kind), ["box", "claude", "codex"]);
  assert.deepEqual(begin([], ["codex"], true).map((i) => i.kind), ["codex"], "Ubuntu is already there");
  assert.equal(begin(q, ["claude"], false).filter((i) => i.kind === "claude").length, 1, "asking twice queues once");
  assert.deepEqual(begin([], [], false).map((i) => i.kind), ["box"], "Ubuntu alone");

  assert.deepEqual(nextStep(q, env), { do: "startBox" });
  q = patch(q, "box", { phase: "running" });
  assert.equal(nextStep(q, { ...env, boxPhase: "downloading" }), null);
  assert.equal(nextStep(q, { ...env, boxIdlePolls: 1 }), null, "the download may not have begun yet");
  assert.equal(nextStep(q, { ...env, boxIdlePolls: 4 })?.do, "fail", "cancelled elsewhere");
  assert.deepEqual(nextStep(q, { ...env, boxPhase: "failed", boxError: "no space" }), { do: "fail", kind: "box", error: "no space" });
  assert.deepEqual(nextStep(q, { ...env, boxInstalled: true }), { do: "done", kind: "box" });

  // Without Ubuntu an agent can't go in: it says so and doesn't wait forever.
  const noBox = patch(q, "box", { phase: "failed", error: "no space" });
  assert.equal(nextStep(noBox, env)?.do, "fail");
  assert.deepEqual(begin(patch(noBox, "claude", { phase: "failed" }), ["claude"], false).filter((i) => i.phase === "waiting").map((i) => i.kind), ["box", "codex", "claude"], "trying an agent again tries Ubuntu again first");

  q = patch(q, "box", { phase: "done" });
  const inBox = { ...env, boxInstalled: true };
  assert.equal(nextStep(q, inBox), null, "waits for the phone to be back with its box");
  assert.deepEqual(nextStep(q, { ...inBox, boxReady: true }), { do: "submit", kind: "claude" });
  assert.deepEqual(nextStep(q, { ...inBox, boxReady: true, have: new Set(["claude"]) }), { do: "done", kind: "claude" });
  q = patch(q, "claude", { phase: "running" });
  assert.equal(nextStep(q, { ...inBox, boxReady: true }), null, "one at a time");
  q = patch(q, "claude", { phase: "failed", error: "x" });
  assert.deepEqual(nextStep(q, { ...inBox, boxReady: true }), { do: "submit", kind: "codex" }, "one failing doesn't stop the next");

  assert.deepEqual(pending(q), ["codex"]);
  assert.deepEqual(resume(JSON.stringify(["box", "codex", "nonsense"])).map((i) => [i.kind, i.phase]), [["box", "waiting"], ["codex", "waiting"]]);
  assert.deepEqual(resume("{broken"), []);
  assert.deepEqual(resume(null), []);

  assert.equal(overall([], null), 0);
  const half = overall(patch(begin([], ["claude"], false), "box", { phase: "running" }), { phase: "downloading", bytesDone: 15, bytesTotal: 30 });
  assert.ok(half > 0 && half < 0.5);
  assert.equal(overall(q.map((i) => ({ ...i, phase: "done" as const })), null), 1);
}

// The cell: every part once, each with a character.
assert.deepEqual(PARTS.map((p) => p.px).sort(), ["atp", "cell", "cytoplasm", "membrane", "mito", "nucleus", "ribosome"]);
for (const p of PARTS) assert.ok(p.px in SPRITES, `${p.px} has a sprite`);
assert.equal(part("nucleus").is, "your main laptop");
assert.equal(part("membrane").is, "your network");
assert.equal(part("atp").is, "spare compute");

// Videos: https only, never bundled.
assert.deepEqual(SCENES.map((s) => s.id), ["fleet", "dropout", "patch"]);
assert.equal(sceneVideo({}), null);
assert.equal(sceneVideo({ video: "  " }), null);
assert.equal(sceneVideo({ video: "http://example.com/a.mp4" }), null);
assert.equal(sceneVideo({ video: "file:///sdcard/a.mp4" }), null);
assert.equal(sceneVideo({ video: "https://videos.example.com/fleet.mp4" }), "https://videos.example.com/fleet.mp4");

// Tour: starts at the nucleus with the fleet story, ends on the whole cell;
// every tab has its own stop with its own character.
assert.equal(TOUR_STEPS[0].px, "nucleus");
assert.deepEqual(TOUR_STEPS[0].also, ["membrane"]);
assert.equal(TOUR_STEPS[0].scene, "fleet");
assert.equal(TOUR_STEPS.at(-1)!.px, "mito");
const tabs = Object.keys(TAB_PARTS) as Tab[];
for (const tab of tabs) assert.ok(TOUR_STEPS.some((s) => s.tab === tab && s.px === TAB_PARTS[tab].px && s.title === TAB_PARTS[tab].title), `${tab} has its stop`);
assert.equal(TOUR_STEPS.find((s) => s.tab === "jobs" && s.px === "ribosome")!.scene, "dropout");
assert.equal(TOUR_STEPS.find((s) => s.tab === "live")!.scene, "patch");
for (const s of TOUR_STEPS) for (const p of [s.px, ...(s.also ?? [])]) assert.ok(p in SPRITES);
// Without This phone (not Android), its stop goes and the rest stay in order.
const noPhone = tourSteps((t) => t !== "phone");
assert.equal(noPhone.length, TOUR_STEPS.length - 1);
assert.ok(noPhone.every((s) => s.tab !== "phone"));
assert.equal(noPhone[0], TOUR_STEPS[0]);

// Stored choices.
assert.equal(readThemePref(null), "dark");
assert.equal(readThemePref("light"), "light");
assert.equal(readThemePref("system"), "system");
assert.equal(readThemePref("purple"), "dark");
assert.equal(tourDue(null), true);
assert.equal(tourDue("done"), false);
assert.equal(tourDue(null, true), false);

// Colour mixing, as CSS color-mix does it.
assert.deepEqual(parse("#fff"), [255, 255, 255, 1]);
assert.deepEqual(parse("rgba(255,255,245,0.075)"), [255, 255, 245, 0.075]);
assert.equal(parse("var(--hi)"), null);
assert.equal(mix("#000000", 50, "#ffffff"), "#808080");
assert.equal(mix("#ff0000", 100, "#00ff00"), "#ff0000");
assert.equal(mix("#ff0000", 0, "#00ff00"), "#00ff00");
assert.equal(mix("#e9e9e5", 28, "transparent"), "rgba(233,233,229,0.28)");
// A transparent side doesn't darken the other.
assert.equal(mix("#ffffff", 50, "rgba(0,0,0,0)"), "rgba(255,255,255,0.5)");

// Sign-in: asked only of online devices that say so; the link survives wrapping and colour.
const dev = (online: boolean, signed_out?: string[]) => ({ online, resources: { signed_out } });
assert.equal(needsSignIn(dev(true, ["claude"]), "claude"), true);
assert.equal(needsSignIn(dev(false, ["claude"]), "claude"), false);
assert.equal(needsSignIn(dev(true), "claude"), false);
assert.equal(signInLink("nothing yet"), null);
assert.equal(
  signInLink("Open:\r\n\x1b[2mhttps://claude.ai/oauth/authorize?code=true&client\r\n_id=abc\x1b[0m\r\n\r\nPaste code here"),
  "https://claude.ai/oauth/authorize?code=true&client_id=abc",
);
// Claude Code's clipboard copy of the link (OSC 52) beats a shortened one drawn on screen.
const fullLink = "https://claude.ai/oauth/authorize?code=true&client_id=9d1c&state=abc";
assert.equal(signInLink(`\x1b]52;c;${Buffer.from(fullLink).toString("base64")}\x07https://claude.ai/oauth/authorize?z-o-Wow\r\n`), fullLink);
// Each agent signs in without a browser on the device; Codex with a one-time code.
const boxDev = { info: { platform: "android", agents: [{ kind: "codex", path: "/usr/local/bin/codex" }] } };
assert.equal(signInScript("codex", boxDev), "'/usr/local/bin/codex' login --device-auth");
assert.equal(deviceCode("Enter this one-time code ABCD-12EF"), "ABCD-12EF");
// An 80-column terminal fits a phone's width without wrapping; a narrow one reads at full size.
assert.equal(fitFontSize(392, 80), 7.25);
assert.ok(fitFontSize(392, 80) * 0.62 * 80 <= 392 - 24, "80 columns fit inside the padding");
assert.equal(fitFontSize(392, 40), 12);
assert.equal(fitFontSize(200, 200), 5, "never smaller than 5");
assert.equal(fitFontSize(0, 80), 12, "before layout: full size");
// The prompt for agents: sets up the tools, names what's online, keeps a phone to light work.
const promptText = agentPrompt([
  { online: true, info: { name: "Pixel", platform: "android", agents: [{ kind: "claude" }] }, resources: { mem_available_mb: 1946 } },
  { online: false, info: { name: "Away", platform: "linux", agents: [] }, resources: { mem_available_mb: 0 } },
]);
assert.match(promptText, /mito mcp install/);
assert.match(promptText, /Pixel \(Android phone, 1\.9 GB free; Claude Code\): small, light tasks only/);
assert.ok(!promptText.includes("Away") && promptText.endsWith("The task: "));

// The backdrop: the same squares for the same size, inside the grid, mostly in the lower half (the membranes).
const a = cristae(98, 200), b = cristae(98, 200);
assert.equal(a.strong, b.strong);
assert.ok(a.cells > 200 && a.cells < 98 * 200 * 0.4, `cells ${a.cells}`);
const sq = [...(a.strong + a.soft).matchAll(/M(\d+) (\d+)h1/g)].map((m) => [Number(m[1]), Number(m[2])]);
assert.equal(sq.length, a.cells);
assert.ok(sq.every(([x, y]) => x >= 0 && x < 98 && y >= 0 && y < 200));
assert.ok(sq.filter(([, y]) => y > 100).length > sq.length * 0.6);
assert.equal(cristae(0, 0).cells >= 0, true);

// Memory: free for Mitochondria is what the scheduler offers. A phone kept a
// third of itself back, so a 2 GB share offered 345 MB.
const phone = (share: number | null, avail = 2836) =>
  ({ info: { platform: "android", reserve_mb: 2491 }, resources: { mem_total_mb: 7474, mem_available_mb: avail, share: share === null ? {} : { mem_mb: share } } }) as never;
const freeMb = (d: never) => Math.round(segments(d, []).items.find((x) => x.kind === "free")!.mb);
assert.equal(freeMb(phone(null)), 345);
assert.equal(freeMb(phone(2048)), 2048);
assert.equal(freeMb(phone(2048, 1500)), 1500 - SHARE_FLOOR_MB);
assert.equal(keptMb(2491, null), 2491);
assert.equal(keptMb(2491, 2048), 768);
const say = (d: never) => summary(d, segments(d, []));
assert.equal(say(phone(2048)), "Mitochondria can use all 2.0 GB you chose. It always leaves 768 MB free for the phone.");
assert.equal(say(phone(2048, 1500)), "Mitochondria can use 732 MB right now, less than the 2.0 GB you chose: the phone has only 1.5 GB free. Closing apps frees more.");
assert.equal(say(phone(null)), "Mitochondria can use 345 MB right now. It keeps 2.4 GB back for the phone; pick an amount to choose yourself.");

// The terminal's input bar: Enter goes on its own, or Claude Code takes a pasted code plus Enter for a paste.
assert.deepEqual(lineParts("abc#def"), ["abc#def", "\r"]);
assert.deepEqual(lineParts(""), ["\r"]);
assert.equal(cleanPaste(" abc#def\n"), "abc#def");
assert.equal(TERMINAL_KEYS.find((k) => k.label === "Enter")!.data, "\r");

// Agents for the Linux box: each installs from npm, after a pinned, checked Node.
assert.deepEqual(AGENT_OPTIONS.map((a) => a.kind), ["claude", "codex", "gemini", "opencode"]);
const claudeScript = installScript("claude");
assert.ok(claudeScript.startsWith("set -e\n"));
assert.ok(claudeScript.includes("npm-cli.js install -g --no-fund --no-audit --loglevel=error @anthropic-ai/claude-code"));
assert.ok(claudeScript.includes(NODE_SHA256.arm64) && claudeScript.includes(NODE_SHA256.x64));
assert.ok(claudeScript.includes('sha256sum -c -'));
assert.ok(claudeScript.includes("libatomic1"), "Node can't start without it in the box");
assert.ok(claudeScript.trimEnd().endsWith("claude --version"));
assert.equal(agentOption("aider"), undefined);
assert.throws(() => installScript("aider" as never));

// Schedules: what was picked becomes the coordinator's timing, and reads back in words.
{
  // Saturday 26 December 2026, from local parts, so any timezone agrees.
  const now = new Date(2026, 11, 26, 20, 0);
  const at = (...p: [number, number, number, number, number]) => ({ kind: "at", expr: new Date(...p).toISOString() });
  const timing = (w: When, from = now) => toTiming(w, from);
  assert.deepEqual(timing({ type: "in_an_hour" }), at(2026, 11, 26, 21, 0));
  assert.deepEqual(timing({ type: "tonight" }), at(2026, 11, 26, 21, 0));
  assert.deepEqual(timing({ type: "tonight" }, new Date(2026, 11, 26, 20, 55)), at(2026, 11, 26, 21, 0));
  assert.deepEqual(timing({ type: "tonight" }, new Date(2026, 11, 26, 20, 56)), at(2026, 11, 27, 21, 0));
  assert.deepEqual(timing({ type: "tomorrow" }, new Date(2026, 11, 31, 23, 0)), at(2027, 0, 1, 9, 0));
  assert.deepEqual(timing({ type: "on", day: new Date(2026, 11, 28), time: "7:05" }), at(2026, 11, 28, 7, 5));
  assert.deepEqual(timing({ type: "on", day: now, time: "19:00" }), { error: "That time has already passed." });
  assert.deepEqual(timing({ type: "on", day: new Date(NaN), time: "19:00" }), { error: "Choose a day." });
  for (const time of ["", "9", "24:00", "09:60", "soon"]) assert.deepEqual(timing({ type: "daily", time }), { error: "Enter a time like 09:00." });
  assert.deepEqual(timing({ type: "daily", time: "21:00" }), { kind: "cron", expr: "0 21 * * *" });
  assert.deepEqual(timing({ type: "weekdays", time: "09:00" }), { kind: "cron", expr: "0 9 * * 1-5" });
  assert.deepEqual(timing({ type: "weekly", weekday: 0, time: "09:30" }), { kind: "cron", expr: "30 9 * * 0" });
  assert.deepEqual(timing({ type: "every", interval: "6h" }), { kind: "every", expr: "6h" });

  const words = (kind: string, expr: string) => describe({ kind, expr });
  assert.equal(words("cron", "0 21 * * *"), "Every day at 21:00");
  assert.equal(words("cron", "0 9 * * 1-5"), "Weekdays at 09:00");
  assert.equal(words("cron", "0 9 * * 1"), "Mondays at 09:00");
  assert.equal(words("cron", "0 9 * * 7"), "Sundays at 09:00");
  assert.equal(words("cron", "*/5 * * * *"), "*/5 * * * *");
  assert.equal(words("cron", "0 9 1 * *"), "0 9 1 * *");
  assert.equal(words("every", "6h"), "Every 6 hours");
  assert.equal(words("every", "1h"), "Every hour");
  assert.equal(words("every", "30m"), "Every 30 minutes");
  assert.equal(words("at", new Date(2026, 11, 27, 21, 0).toISOString()), "Once, 27 Dec at 21:00");
}

console.log("logic: ok");
