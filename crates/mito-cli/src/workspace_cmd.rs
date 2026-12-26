//! `mito workspace`: folders that jobs on every device work on.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use mito_proto::workspace::{MARKER, marker_name, marker_text, name_from};
use mito_proto::{Workspace, WorkspaceChange, valid_workspace_name};
use serde_json::{Value, json};

use crate::client::{Client, enc};

#[derive(Subcommand)]
pub enum WorkspaceCmd {
    /// Make a folder a workspace: writes MITO.md in it. Run it on the main computer.
    Init {
        /// The folder (default: this one). It can hold several projects.
        dir: Option<PathBuf>,
        /// Its name (default: the folder's).
        #[arg(long)]
        name: Option<String>,
    },
    /// List workspaces.
    List,
    /// What jobs changed in a workspace, newest first.
    Changes {
        /// Default: the workspace you are in.
        name: Option<String>,
    },
    /// Whether changes go into the folder by themselves when a job succeeds.
    /// If the same lines changed there, an agent combines both; `mito undo` takes one out.
    Auto {
        #[arg(value_parser = ["on", "off"])]
        state: String,
        /// Default: the workspace you are in.
        name: Option<String>,
    },
    /// Stop using a folder as a workspace. The folder and its files stay.
    Rm { name: String },
}

/// The workspace `dir` is in: the nearest folder upwards with a `MITO.md`.
pub fn around(dir: &Path) -> Option<String> {
    dir.ancestors().find_map(|d| marker_name(&std::fs::read_to_string(d.join(MARKER)).ok()?))
}

/// The workspace this program was started in, if the network knows it.
pub async fn current(c: &Client) -> Option<String> {
    let name = around(&std::env::current_dir().ok()?)?;
    let list: Vec<Workspace> = c.get("/api/workspaces").await.ok()?;
    list.into_iter().any(|w| w.name == name && !w.missing).then_some(name)
}

fn init(dir: Option<PathBuf>, name: Option<String>) -> Result<PathBuf> {
    let dir = std::path::absolute(dir.unwrap_or_else(|| ".".into()))?;
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    if let Some(n) = &name
        && !valid_workspace_name(n)
    {
        bail!("a workspace's name is lowercase letters, digits and dashes, like my-shop");
    }
    let file = dir.join(MARKER);
    let there = std::fs::read_to_string(&file).ok();
    match (there.as_deref().map(marker_name), &name) {
        (Some(Some(has)), Some(n)) if has != *n => bail!("{} already names it {has}; change it there", file.display()),
        (Some(Some(_)), _) => {}
        (Some(None), _) => bail!("{} is there but doesn't start with a name; add this at its top:\n---\nworkspace: my-name\n---", file.display()),
        (None, _) => {
            let name = name.unwrap_or_else(|| name_from(&dir.file_name().unwrap_or_default().to_string_lossy()));
            std::fs::write(&file, marker_text(&name)).with_context(|| format!("cannot write {}", file.display()))?;
        }
    }
    Ok(dir)
}

async fn which(c: &Client, name: Option<String>) -> Result<String> {
    match name {
        Some(n) => Ok(n),
        None => current(c).await.context("not in a workspace; say which one (see `mito workspace list`)"),
    }
}

pub async fn dispatch(c: &Client, cmd: WorkspaceCmd) -> Result<i32> {
    match cmd {
        WorkspaceCmd::Init { dir, name } => {
            let dir = init(dir, name)?;
            let v: Value = c.post("/api/workspaces", &json!({ "path": dir })).await?;
            let name = v["name"].as_str().unwrap_or_default();
            println!("{name}\t{}", dir.display());
            eprintln!("mito: {name} is a workspace now; {MARKER} in it is what every agent reads first");
        }
        WorkspaceCmd::List => {
            let list: Vec<Workspace> = c.get("/api/workspaces").await?;
            if list.is_empty() {
                eprintln!("mito: no workspaces yet; make one with `mito workspace init` in a folder");
            }
            for w in list {
                let projects = if w.projects.is_empty() { "one project".to_string() } else { w.projects.join(", ") };
                let note = if w.missing { "  (folder not found)".to_string() } else if w.waiting > 0 { format!("  {} to apply", w.waiting) } else { String::new() };
                let note = if w.auto { format!("  applies by itself{note}") } else { note };
                println!("{:<20}  {}  [{projects}]{note}", w.name, w.path);
            }
        }
        WorkspaceCmd::Changes { name } => {
            let name = which(c, name).await?;
            let list: Vec<WorkspaceChange> = c.get(&format!("/api/workspaces/{}/changes", enc(&name))).await?;
            if list.is_empty() {
                eprintln!("mito: no changes in {name} yet");
            }
            for x in list {
                let state = if x.applied_ms.is_some() { "applied" } else if x.closed { "closed" } else { "waiting" };
                println!("{}  {state:<8} {:<16} {}  {}", x.job_id, x.device.unwrap_or_default(), x.changes, x.title);
                if let Some(n) = x.note {
                    println!("              {n}");
                }
            }
        }
        WorkspaceCmd::Auto { state, name } => {
            let name = which(c, name).await?;
            let on = state == "on";
            let _: Value = c.post(&format!("/api/workspaces/{}", enc(&name)), &json!({ "auto": on })).await?;
            eprintln!("mito: changes to {name} {}", if on { "go in by themselves from now on; `mito undo <job>` takes one out" } else { "wait for `mito apply <job>`" });
        }
        WorkspaceCmd::Rm { name } => {
            c.delete::<Value>(&format!("/api/workspaces/{}", enc(&name))).await?;
            eprintln!("mito: {name} is no longer a workspace; its folder is unchanged");
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_becomes_a_workspace_once_and_is_found_from_inside() {
        let root = std::env::temp_dir().join(format!("mito-init-{}", mito_proto::new_id())).join("My Shop");
        std::fs::create_dir_all(root.join("web/src")).unwrap();
        assert_eq!(around(&root.join("web/src")), None);
        init(Some(root.clone()), None).unwrap();
        assert_eq!(around(&root.join("web/src")).as_deref(), Some("my-shop"));
        // Again, with the user's own notes in it: they stay.
        let mut notes = std::fs::read_to_string(root.join(MARKER)).unwrap();
        notes.push_str("Use pnpm.\n");
        std::fs::write(root.join(MARKER), &notes).unwrap();
        init(Some(root.clone()), None).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(MARKER)).unwrap(), notes);
        assert!(init(Some(root.clone()), Some("other".into())).is_err());
        assert!(init(Some(root.join("web")), Some("Bad Name".into())).is_err());
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn names_come_out_usable() {
        for (from, to) in [("openagentdistib", "openagentdistib"), ("My App_2", "my-app-2"), ("फोल्डर", "workspace"), ("--x", "x")] {
            assert_eq!(name_from(from), to);
            assert!(valid_workspace_name(&name_from(from)));
        }
    }
}
