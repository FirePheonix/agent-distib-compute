// The prompt that gets a coding agent working across all of your devices.
// The desktop app has the same file: desktop/ui/src/lib/agentPrompt.ts.

type DeviceLike = {
  online: boolean;
  info: { name: string; platform: string; agents: { kind: string }[] };
  resources: { mem_available_mb: number };
};

const AGENT_NAMES: Record<string, string> = { claude: "Claude Code", codex: "Codex", gemini: "Gemini CLI", opencode: "OpenCode", aider: "Aider" };
const PLATFORM_NAMES: Record<string, string> = { windows: "Windows", macos: "Mac", linux: "Linux", android: "Android" };

function describe(d: DeviceLike): string {
  const phone = d.info.platform === "android";
  const kind = `${PLATFORM_NAMES[d.info.platform] ?? d.info.platform} ${phone ? "phone" : "computer"}`;
  const free = `${(d.resources.mem_available_mb / 1024).toFixed(1)} GB free`;
  const agents = d.info.agents.map((a) => AGENT_NAMES[a.kind] ?? a.kind);
  const what = agents.length ? `; ${agents.join(", ")}` : "; no agents, shell commands only";
  return `- ${d.info.name} (${kind}, ${free}${what})${phone ? ": small, light tasks only" : ""}`;
}

/** A prompt to paste into Claude Code, Codex, Gemini CLI or OpenCode: it installs the
 *  mito tools if they're missing, then splits the task across the devices that are
 *  online, each piece where it fits, and brings the changes back for review. */
export function agentPrompt(devices: DeviceLike[]): string {
  const online = devices.filter((d) => d.online);
  const lines = [
    "Work on this across all of my devices with Mitochondria.",
    "",
    "1. If you don't have the mito tools (mito_devices, mito_spawn_agent, mito_run…), run `mito mcp install` in a terminal, then ask me to restart you.",
    "2. Call mito_devices first: each device's free memory, its agents and toolchains, and what is already running there.",
    "3. Split the task into independent pieces and run them at the same time: mito_spawn_agent for a coding agent with its own brief, mito_run for a shell command. Put each piece where it fits: builds and test suites on the device with the most free memory, small light jobs on a phone, nothing on a device that is busy or low on battery. Keep the parts that depend on each other together.",
    "4. Give every piece a short, self-contained brief, and decide how its result comes back. If you are in a workspace (mito_workspaces says so), agents work on a copy of it by themselves; otherwise a piece that changes files gets the repo. Either way its edits return as a diff. A question, review or research asks for the answer in the final message, with the repo only if it has to read the code. Agents in the same run can coordinate with mito_send and mito_inbox.",
    "5. Follow the jobs. When they finish, read their answers, bring any changes back with mito_diff, show me the diffs and say which device did what, before anything is applied.",
  ];
  if (online.length) lines.push("", "My devices right now:", ...online.map(describe));
  lines.push("", "The task: ");
  return lines.join("\n");
}
