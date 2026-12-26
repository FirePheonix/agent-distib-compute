//! `mito diff` and `mito apply`: bring a job's changes back to this machine.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use mito_proto::JobChanges;

use crate::client::{Client, enc};

pub async fn fetch(c: &Client, id: &str) -> Result<JobChanges> {
    c.get(&format!("/api/jobs/{}/changes", enc(id))).await
}

/// The patch as bytes, ready for `git apply`.
pub fn patch_bytes(ch: &JobChanges) -> Result<Vec<u8>> {
    if ch.base64 {
        use base64::Engine;
        Ok(base64::engine::general_purpose::STANDARD.decode(&ch.patch).context("the stored patch is not valid base64")?)
    } else {
        Ok(ch.patch.clone().into_bytes())
    }
}

/// `mito diff <id>`: print the patch (or just the stat).
pub async fn diff(c: &Client, id: &str, stat: bool) -> Result<i32> {
    let ch = fetch(c, id).await?;
    if ch.summary.is_empty() {
        eprintln!("mito: job {id} changed no files");
        return Ok(0);
    }
    if stat || ch.summary.too_large {
        print!("{}", ch.stat);
        if ch.summary.too_large && !stat {
            eprintln!("mito: the patch was too large to keep; the files stay in the job's workspace on its device for a day");
        }
        return Ok(0);
    }
    std::io::stdout().write_all(&patch_bytes(&ch)?)?;
    Ok(0)
}

/// Have the main machine put a job's changes into its workspace's folder.
pub async fn into_workspace(c: &Client, id: &str, check: bool) -> Result<serde_json::Value> {
    c.post(&format!("/api/jobs/{}/apply", enc(id)), &serde_json::json!({ "check": check })).await
}

/// `mito undo <id>`: take a job's changes out of its workspace's folder again.
pub async fn undo(c: &Client, id: &str) -> Result<i32> {
    let v: serde_json::Value = c.post(&format!("/api/jobs/{}/undo", enc(id)), &serde_json::json!({})).await?;
    eprintln!("mito: job {id}'s changes are out of the workspace {}", v["workspace"].as_str().unwrap_or_default());
    Ok(0)
}

/// `mito apply <id>`: apply the job's patch to the git repository here.
/// (or, for a job in a workspace, to the workspace's folder on the main machine).
pub async fn apply(c: &Client, id: &str, check: bool) -> Result<i32> {
    if let Some(name) = c.job(id).await?.spec.workspace.name() {
        let v = into_workspace(c, id, check).await?;
        print!("{}", v["stat"].as_str().unwrap_or_default());
        eprintln!("mito: {} job {id}'s changes {} the workspace {name}", if check { "can apply" } else { "applied" }, if check { "to" } else { "in" });
        return Ok(0);
    }
    let ch = fetch(c, id).await?;
    if ch.summary.is_empty() {
        eprintln!("mito: job {id} changed no files; nothing to apply");
        return Ok(0);
    }
    if ch.summary.too_large {
        bail!("job {id}'s patch was too large to keep ({}); the files stay in its workspace on its device for a day", ch.summary);
    }
    let top = git_out(&["rev-parse", "--show-toplevel"]).context("mito apply runs inside a git repository")?;
    let top = top.trim();
    let has_base = ch.base.as_deref().is_some_and(|b| git_out(&["-C", top, "cat-file", "-e", &format!("{b}^{{commit}}")]).is_ok());
    if let Some(b) = &ch.base
        && !has_base
    {
        eprintln!("mito: the job started from commit {b}, which this repository does not have; applying without a 3-way merge");
    }
    let patch = patch_bytes(&ch)?;
    let mut args = vec!["apply", "--whitespace=nowarn"];
    if check {
        args.push("--check");
    }
    if git_apply(top, &args, &patch)? {
        if !check {
            print!("{}", ch.stat);
        }
        eprintln!("mito: {} job {id}'s changes ({})", if check { "can apply" } else { "applied" }, ch.summary);
        return Ok(0);
    }
    if has_base && !check {
        // Fall back to a 3-way merge against the job's starting commit; it
        // leaves conflict markers (and stages what merged) instead of failing.
        eprintln!("mito: the patch does not apply cleanly; trying a 3-way merge");
        if git_apply(top, &["apply", "--3way", "--whitespace=nowarn"], &patch)? {
            print!("{}", ch.stat);
            eprintln!("mito: applied job {id}'s changes with a 3-way merge ({})", ch.summary);
            return Ok(0);
        }
        bail!("the 3-way merge of job {id}'s changes left conflicts or failed; see git's messages above (git status)");
    }
    bail!("job {id}'s changes do not apply here; see them with `mito diff {id}`")
}

fn git_out(args: &[&str]) -> Result<String> {
    let o = Command::new("git").args(args).stderr(Stdio::null()).output().context("git is not installed")?;
    if !o.status.success() {
        bail!("git {} failed", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Run `git <args>` in `dir` with `patch` on stdin; true if it succeeded.
fn git_apply(dir: &str, args: &[&str], patch: &[u8]) -> Result<bool> {
    let mut child = Command::new("git").args(args).current_dir(dir).stdin(Stdio::piped()).spawn().context("git is not installed")?;
    child.stdin.take().expect("piped").write_all(patch)?;
    Ok(child.wait()?.success())
}
