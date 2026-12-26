//! This device's copies of workspaces.
//!
//! A workspace is a folder on the main machine (see `WorkspaceSpec::named`).
//! The first job in it brings the whole folder here once, as a bare
//! repository under `copies/`; later jobs only bring what changed since. Each
//! job then gets files of its own, made from the copy, so two at a time don't
//! get in each other's way and one can't leave anything behind for the next.

use std::path::{Path, PathBuf};

use crate::changes::{host_or_box, run};
use crate::linuxbox::{BoxConfig, RECORD};

/// Where a device's copies are kept.
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("copies")
}

/// Same as on the main machine: bytes stay as they are, so the patch made
/// here fits the files there. `Baseline` takes this over for its own record.
const RAW: &str = "* -text -filter -ident -working-tree-encoding\n";

/// Where to ask for a workspace's files.
#[derive(Clone, Debug)]
pub struct Source {
    pub addr: String,
    pub token: String,
}

/// One job at a time updates or reads a copy.
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fill `ws`, an empty folder, with the workspace `name` as it is now. Says
/// what it did: "copied" (all of it), "updated" or "up to date".
pub async fn checkout(data_dir: &Path, name: &str, job_id: &str, ws: &Path, source: &Source, inside: Option<&BoxConfig>) -> Result<&'static str, String> {
    if !mito_proto::valid_workspace_name(name) {
        return Err(format!("refusing workspace {name:?}"));
    }
    let _one = BUSY.lock().await;
    let copy = dir(data_dir).join(format!("{name}.git"));
    let how = match update(&copy, name, job_id, ws, source, inside).await {
        Ok(how) => how,
        // A copy that broke (the phone died half way) is made again.
        Err(Fail::Copy(_)) if have(&copy).is_some() => {
            let _ = tokio::fs::remove_dir_all(&copy).await;
            update(&copy, name, job_id, ws, source, inside).await.map_err(Fail::text)?
        }
        Err(e) => return Err(e.text()),
    };
    let from = seen(&copy, inside);
    let git = |args: Vec<&str>| host_or_box(inside, ws, &copy, ws, &args);
    run(git(vec!["clone", "--quiet", "--no-local", "--no-checkout", "-c", "core.autocrlf=false", &from, "."])?, "clone", usize::MAX).await?;
    let info = ws.join(".git/info");
    std::fs::create_dir_all(&info).and_then(|_| std::fs::write(info.join("attributes"), RAW)).map_err(|e| e.to_string())?;
    run(git(vec!["reset", "--quiet", "--hard", "HEAD"])?, "checkout", usize::MAX).await?;
    // It would point at a path the job can't see.
    let _ = run(git(vec!["remote", "remove", "origin"])?, "remote", usize::MAX).await;
    Ok(how)
}

enum Fail {
    /// Our copy is no good.
    Copy(String),
    /// The main machine said no, or didn't answer.
    Source(String),
}

impl Fail {
    fn text(self) -> String {
        match self {
            Fail::Copy(e) | Fail::Source(e) => e,
        }
    }
}

/// Remove copies no job used for a month (they come back when one does).
pub fn sweep(data_dir: &Path) {
    let old = |p: &Path| std::fs::metadata(p.join("mito-snapshot")).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 30 * 86_400));
    let Ok(_one) = BUSY.try_lock() else { return };
    for d in std::fs::read_dir(dir(data_dir)).into_iter().flatten().flatten().filter(|d| old(&d.path())) {
        let _ = std::fs::remove_dir_all(d.path());
    }
}

/// The snapshot the copy holds, noted once it was completely there.
fn have(copy: &Path) -> Option<String> {
    let s = std::fs::read_to_string(copy.join("mito-snapshot")).ok()?.trim().to_string();
    is_commit(&s).then_some(s)
}

fn is_commit(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The copy's path as the git that is run sees it.
fn seen(copy: &Path, inside: Option<&BoxConfig>) -> String {
    if inside.is_some() { RECORD.to_string() } else { copy.display().to_string() }
}

async fn update(copy: &Path, name: &str, job_id: &str, ws: &Path, source: &Source, inside: Option<&BoxConfig>) -> Result<&'static str, Fail> {
    std::fs::create_dir_all(copy).map_err(|e| Fail::Source(format!("cannot create {}: {e}", copy.display())))?;
    let at = seen(copy, inside);
    let had = have(copy);
    let git_dir = format!("--git-dir={at}");
    if had.is_none() {
        let c = host_or_box(inside, copy, copy, ws, &["init", "--quiet", "--bare", &at]).map_err(Fail::Source)?;
        run(c, "init", usize::MAX).await.map_err(Fail::Source)?;
        std::fs::write(copy.join("HEAD"), "ref: refs/heads/main\n").map_err(|e| Fail::Source(e.to_string()))?;
    }
    let mut path = format!("/worker/workspaces/{name}?job={job_id}");
    if let Some(h) = &had {
        path.push_str(&format!("&have={h}"));
    }
    let file = copy.join("incoming.bundle");
    let now = crate::net::download(&source.addr, &path, &source.token, &file).await.map_err(|e| Fail::Source(format!("could not get the workspace {name} from the main computer: {e:#}")))?;
    let Some(now) = now.filter(|c| is_commit(c)) else {
        return Err(Fail::Source("the main computer didn't say which snapshot it sent".into()));
    };
    if had.as_ref() == Some(&now) {
        // Its time says when the copy was last used.
        let _ = std::fs::write(copy.join("mito-snapshot"), &now);
        let _ = std::fs::remove_file(&file);
        return Ok("up to date");
    }
    let _ = std::fs::remove_file(copy.join("mito-snapshot"));
    let bundle = format!("{at}/incoming.bundle");
    let got = match host_or_box(inside, copy, copy, ws, &[&git_dir, "fetch", "--quiet", "--no-tags", &bundle, "+refs/heads/main:refs/heads/main"]) {
        Ok(c) => run(c, "fetch", usize::MAX).await,
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&file);
    got.map_err(|e| {
        // Noted again so the caller knows there was a copy to throw away.
        if let Some(h) = &had {
            let _ = std::fs::write(copy.join("mito-snapshot"), h);
        }
        Fail::Copy(e)
    })?;
    std::fs::write(copy.join("mito-snapshot"), &now).map_err(|e| Fail::Source(e.to_string()))?;
    Ok(if had.is_some() { "updated" } else { "copied" })
}
