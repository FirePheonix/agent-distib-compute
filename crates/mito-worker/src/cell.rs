//! An agent job as a cell of its run: it gets mito itself (the `mito`
//! command, and the `mito` MCP server wired into the agent), and a brief
//! that tells it where it is and how its work goes home.
//!
//! The job's own token never goes on a command line: it sits in a private
//! file, `cells/<job>/mito.json`, that `mito mcp --cell <file>` reads.

use std::path::{Path, PathBuf};

use mito_proto::{JobKind, JobSpec, WorkspaceSpec};
use serde_json::json;

/// What the coordinator gave this job, plus where it runs.
#[derive(Clone, Debug)]
pub struct Cell {
    /// The coordinator's base URL, e.g. `http://192.168.1.20:7070`.
    pub url: String,
    pub token: String,
    pub job_id: String,
    pub run: Option<String>,
    pub parent: Option<String>,
    pub device: String,
    /// The `mito` command, when this device has it.
    pub mito: Option<PathBuf>,
    /// Where else the coordinator can be reached (`host:port`), for the
    /// agent's `mito` when the main machine goes away.
    pub fallbacks: Vec<String>,
}

/// The `mito` command next to this program (the desktop app and the CLI
/// download ship them together), else on PATH.
pub fn find_mito() -> Option<PathBuf> {
    let name = if cfg!(windows) { "mito.exe" } else { "mito" };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file())
        .or_else(|| crate::platform::which("mito"))
}

impl Cell {
    pub fn dir(data_dir: &Path, job_id: &str) -> PathBuf {
        data_dir.join("cells").join(job_id)
    }

    /// Variables for the job, so the plain `mito` command works in it.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut v = vec![
            ("MITO_URL".to_string(), self.url.clone()),
            ("MITO_TOKEN".to_string(), self.token.clone()),
            ("MITO_DEVICE".to_string(), self.device.clone()),
        ];
        if let Some(run) = &self.run {
            v.push(("MITO_GROUP".to_string(), run.clone()));
        }
        if let Some(dir) = self.mito.as_ref().and_then(|m| m.parent()) {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut parts = vec![dir.to_path_buf()];
            parts.extend(std::env::split_paths(&path));
            if let Ok(joined) = std::env::join_paths(parts) {
                v.push(("PATH".to_string(), joined.to_string_lossy().into_owned()));
            }
        }
        v
    }

    /// Write the private files the agent's MCP config points at. Returns the
    /// variables that wire it up for agents configured through the
    /// environment (OpenCode, Gemini CLI).
    pub fn prepare(&self, dir: &Path, agent: &str) -> std::io::Result<Vec<(String, String)>> {
        std::fs::create_dir_all(dir)?;
        let fallbacks: Vec<String> = self.fallbacks.iter().map(|a| format!("http://{a}")).collect();
        let profile = json!({ "url": self.url, "token": self.token, "group": self.run, "job_id": self.job_id, "fallbacks": fallbacks });
        write_private(&dir.join("mito.json"), &profile.to_string())?;
        let Some(mito) = &self.mito else { return Ok(Vec::new()) };
        let server_args = self.server_args(dir);
        let mito = mito.to_string_lossy().into_owned();
        let mut env = Vec::new();
        match agent.to_ascii_lowercase().as_str() {
            "claude" => {
                let cfg = json!({ "mcpServers": { "mito": { "type": "stdio", "command": mito, "args": server_args } } });
                write_private(&dir.join("claude-mcp.json"), &cfg.to_string())?;
            }
            "opencode" => {
                let mut cmd = vec![mito];
                cmd.extend(server_args);
                let cfg = json!({ "mcp": { "mito": { "type": "local", "command": cmd, "enabled": true } } });
                env.push(("OPENCODE_CONFIG_CONTENT".to_string(), cfg.to_string()));
            }
            "gemini" => {
                // System defaults: the lowest-precedence settings, merged with the user's own servers.
                let cfg = json!({ "mcpServers": { "mito": { "command": mito, "args": server_args, "trust": true } } });
                let file = dir.join("gemini-defaults.json");
                write_private(&file, &cfg.to_string())?;
                env.push(("GEMINI_CLI_SYSTEM_DEFAULTS_PATH".to_string(), file.to_string_lossy().into_owned()));
            }
            _ => {}
        }
        Ok(env)
    }

    fn server_args(&self, dir: &Path) -> Vec<String> {
        vec!["mcp".to_string(), "--cell".to_string(), dir.join("mito.json").to_string_lossy().into_owned()]
    }

    /// The job as this cell runs it: the brief added, and for claude and
    /// codex the MCP server passed as arguments. Other jobs are unchanged.
    pub fn adjust(&self, mut spec: JobSpec, dir: &Path, results: &str) -> JobSpec {
        let JobKind::Agent { agent, args, .. } = &mut spec.kind else { return spec };
        let kind = agent.to_ascii_lowercase();
        let mut extra = Vec::new();
        if let Some(mito) = &self.mito {
            match kind.as_str() {
                "claude" => {
                    extra.push("--mcp-config".to_string());
                    extra.push(dir.join("claude-mcp.json").to_string_lossy().into_owned());
                    if !has_flag(args, "--allowedTools") && !has_flag(args, "--dangerously-skip-permissions") {
                        extra.push(mito_proto::agents::ALLOW_MITO.to_string());
                    }
                }
                "codex" => {
                    // TOML literal strings, so Windows paths need no escaping.
                    let list = self.server_args(dir).iter().map(|a| format!("'{a}'")).collect::<Vec<_>>().join(",");
                    extra.push("-c".to_string());
                    extra.push(format!("mcp_servers.mito.command='{}'", mito.to_string_lossy()));
                    extra.push("-c".to_string());
                    extra.push(format!("mcp_servers.mito.args=[{list}]"));
                }
                _ => {}
            }
        }
        extra.append(args);
        *args = extra;
        tell(spec, self.brief(results))
    }

    /// What the agent is told about where it runs and how its work goes home.
    pub fn brief(&self, results: &str) -> String {
        let from = match &self.parent {
            Some(p) => format!("by job {p}"),
            None => "by the orchestrator".to_string(),
        };
        let run = self.run.as_deref().unwrap_or("(none)");
        let mut s = format!(
            "You are a cell in a Mitochondria run: an agent started {from} on the device \"{}\", one of several devices working on the same run.\n\
             - Run: {run}. Your job id: {}.\n\
             {results}\
             - Send work to another device only if your task asks for it.\n",
            self.device, self.job_id
        );
        if self.mito.is_some() {
            s.push_str(
                "- The `mito` tools let you work with the rest of the run: mito_peers (who else is in it, where, doing what), \
                 mito_send (a message to a job id, \"parent\", \"orchestrator\" or \"run\" for everyone), mito_inbox (your messages; wait_secs waits for one), \
                 and mito_spawn_agent / mito_run to split off work, which joins this run as your children.\n\
                 - The same is there as the `mito` command: `mito peers`, `mito send <to> \"text\"`, `mito inbox --wait 60`.\n\
                 - If only the orchestrator can answer a question, send it to \"parent\" and wait on mito_inbox rather than guessing.\n\
                 - Check mito_inbox before you finish, in case someone needs something from you.\n",
            );
        } else {
            s.push_str("- The mito tools are not installed on this device, so work on your own and put everything in your final message.\n");
        }
        s
    }
}

/// How this job's work gets back, so the agent picks the right way: edited
/// files come home as a diff by themselves, anything else has to be said.
/// `recorded`: the worker is keeping track of the workspace's changes.
pub fn results_brief(workspace: &WorkspaceSpec, recorded: bool) -> String {
    let place = match workspace.name() {
        Some(name) => format!("- You are in the workspace \"{name}\", a copy of the user's folder as it is right now, uncommitted work included. It can hold several projects, each in a folder of its own. Read MITO.md at the top first. The projects' git histories are not here; `git diff` shows your own changes.\n"),
        None => String::new(),
    };
    let how = match workspace {
        WorkspaceSpec::Git { .. } if recorded => {
            "- Decide which way your result goes back:\n  \
               1. The task is to change something (code, docs, config, designs): edit the files. Everything you change, add or delete in the workspace goes back by itself as one diff, which is reviewed and applied. Don't paste the diff or whole files in your message; say briefly what you changed, why, and what to check.\n  \
               2. The task wants an answer (a question, a review, research, a plan): change no files, and put the whole answer in your final message.\n\
             - Leave no scratch files or reports in the workspace: they would be in the diff.\n"
        }
        WorkspaceSpec::Git { .. } => {
            "- Your file changes can't be collected on this device. If the task changes files, end your final message with the output of `git diff` (after `git add -N .`), complete.\n"
        }
        WorkspaceSpec::Isolated => {
            "- Your workspace starts empty and its files do not go back. Put everything that was asked for in your final message, the full contents of any files included.\n"
        }
        WorkspaceSpec::Path { .. } => {
            "- You are in the user's own folder: what you change there is changed for real, so touch only what the task needs and say what you changed.\n"
        }
    };
    format!(
        "{place}\
         - Your final message is your result. It goes back to whoever started you, so make it complete and self-contained.\n\
         {how}\
         - Do not push, open pull requests or deploy unless your task says to.\n"
    )
}

/// The agent job with `brief` added: to claude's system prompt, or in front of
/// another agent's prompt.
pub fn tell(mut spec: JobSpec, brief: String) -> JobSpec {
    let JobKind::Agent { agent, prompt, args } = &mut spec.kind else { return spec };
    if agent.eq_ignore_ascii_case("claude") {
        args.splice(0..0, ["--append-system-prompt".to_string(), brief]);
    } else {
        *prompt = format!("{brief}\n\n---\n\nYour task:\n\n{prompt}");
    }
    spec
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag || a.starts_with(&format!("{flag}=")))
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(text.as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(mito: bool) -> Cell {
        Cell {
            url: "http://10.0.0.2:7070".into(),
            token: "secret".into(),
            job_id: "j1".into(),
            run: Some("mcp-laptop-1".into()),
            parent: None,
            device: "desktop".into(),
            mito: mito.then(|| PathBuf::from("/opt/mito/mito")),
            fallbacks: vec!["10.0.0.9:7070".into()],
        }
    }

    fn agent(kind: &str) -> JobSpec {
        JobSpec::new(JobKind::Agent { agent: kind.into(), prompt: "Write the README".into(), args: vec!["--model".into(), "x".into()] })
    }

    fn parts(spec: &JobSpec) -> (String, Vec<String>) {
        match &spec.kind {
            JobKind::Agent { prompt, args, .. } => (prompt.clone(), args.clone()),
            _ => unreachable!(),
        }
    }

    #[test]
    fn claude_gets_the_server_and_the_brief_as_flags_and_keeps_its_prompt() {
        let (prompt, args) = parts(&cell(true).adjust(agent("claude"), Path::new("/d/cells/j1"), "- RESULTS\n"));
        assert_eq!(prompt, "Write the README");
        let i = args.iter().position(|a| a == "--mcp-config").unwrap();
        assert!(args[i + 1].ends_with("claude-mcp.json"));
        assert!(args.contains(&"--allowedTools=mcp__mito".to_string()));
        // Having the mito tools must not cost it editing its workspace.
        let run = mito_proto::agents::job_args(&agent("claude"), "claude", &prompt, &args);
        assert!(run.contains(&"--allowedTools=Edit(./**)".to_string()), "{run:?}");
        let b = args.iter().position(|a| a == "--append-system-prompt").unwrap();
        assert!(args[b + 1].contains("j1") && args[b + 1].contains("mito_inbox"));
        // The caller's own flags come last, so they win.
        assert_eq!(&args[args.len() - 2..], ["--model", "x"]);
        assert!(!args.iter().any(|a| a.contains("secret")), "the token never goes on the command line");
    }

    #[test]
    fn other_agents_get_the_brief_before_their_task() {
        let (prompt, args) = parts(&cell(true).adjust(agent("codex"), Path::new("/d/cells/j1"), "- RESULTS\n"));
        assert!(prompt.starts_with("You are a cell") && prompt.ends_with("Write the README"));
        assert!(args.iter().any(|a| a.starts_with("mcp_servers.mito.command='")));
        assert!(args.iter().any(|a| a.starts_with("mcp_servers.mito.args=['mcp','--cell',")));
        let (prompt, args) = parts(&cell(true).adjust(agent("gemini"), Path::new("/d/cells/j1"), "- RESULTS\n"));
        assert!(prompt.contains("Your task:"));
        assert_eq!(args, ["--model", "x"]);
    }

    #[test]
    fn without_mito_on_the_device_the_brief_says_so() {
        let (_, args) = parts(&cell(false).adjust(agent("claude"), Path::new("/d"), "- RESULTS\n"));
        assert!(!args.contains(&"--mcp-config".to_string()));
        let b = args.iter().position(|a| a == "--append-system-prompt").unwrap();
        assert!(args[b + 1].contains("not installed"));
    }

    #[test]
    fn shell_jobs_are_left_alone() {
        let s = JobSpec::shell("make");
        assert_eq!(cell(true).adjust(s.clone(), Path::new("/d"), "- RESULTS\n").kind, s.kind);
    }

    #[test]
    fn files_hold_the_token_and_env_wires_opencode_and_gemini() {
        let dir = std::env::temp_dir().join(format!("mito-cell-{}", std::process::id()));
        let c = cell(true);
        assert!(c.prepare(&dir, "claude").unwrap().is_empty());
        let profile: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("mito.json")).unwrap()).unwrap();
        assert_eq!(profile["token"], "secret");
        assert_eq!(profile["group"], "mcp-laptop-1");
        assert_eq!(profile["fallbacks"][0], "http://10.0.0.9:7070", "the standby, for when the main machine goes away");
        let mcp: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("claude-mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["mito"]["args"][0], "mcp");
        let env = c.prepare(&dir, "opencode").unwrap();
        assert!(env[0].0 == "OPENCODE_CONFIG_CONTENT" && env[0].1.contains("\"local\"") && !env[0].1.contains("secret"));
        let env = c.prepare(&dir, "gemini").unwrap();
        assert_eq!(env[0].0, "GEMINI_CLI_SYSTEM_DEFAULTS_PATH");
        std::fs::remove_dir_all(&dir).unwrap();
        let vars: std::collections::HashMap<_, _> = c.env().into_iter().collect();
        assert_eq!(vars["MITO_URL"], "http://10.0.0.2:7070");
        assert_eq!(vars["MITO_GROUP"], "mcp-laptop-1");
        assert!(vars["PATH"].starts_with(&*PathBuf::from("/opt/mito").to_string_lossy()));
    }

    #[test]
    fn the_agent_is_told_the_way_its_work_really_goes_back() {
        let git = WorkspaceSpec::Git { url: "https://x/y.git".into(), rev: None };
        let diff = results_brief(&git, true);
        assert!(diff.contains("goes back by itself as one diff") && diff.contains("change no files, and put the whole answer"), "{diff}");
        let ws = results_brief(&WorkspaceSpec::named("shop"), true);
        assert!(ws.contains("workspace \"shop\"") && ws.contains("MITO.md") && ws.contains("one diff"), "{ws}");
        assert!(!diff.contains("MITO.md"));
        // Nothing records the changes: they must be in the message, or they are lost.
        assert!(results_brief(&git, false).contains("output of `git diff`"));
        // No repository: files written there go nowhere.
        assert!(results_brief(&WorkspaceSpec::Isolated, false).contains("files do not go back"));
        assert!(results_brief(&WorkspaceSpec::Path { path: "/home/me".into() }, false).contains("changed for real"));

        let (prompt, args) = parts(&tell(agent("claude"), "BRIEF".into()));
        assert_eq!(&args[..2], ["--append-system-prompt", "BRIEF"]);
        assert!(!prompt.contains("BRIEF"));
        assert!(parts(&tell(agent("codex"), "BRIEF".into())).0.starts_with("BRIEF"));
    }
}
