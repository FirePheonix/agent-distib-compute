//! What a job changed in its git workspace.
//!
//! The workspace's own `.git` is written by the job, so the worker never runs
//! git against it once the job has started: its config can make git run
//! commands (`core.fsmonitor`, filters, `diff.external`…), and for a Docker
//! job that would let code meant to stay in the container run on the host.
//! Instead the worker keeps a bare repository of its own outside the
//! workspace, records the freshly cloned files in it before the job starts,
//! and afterwards compares the workspace with that record, using
//! `--git-dir` and `--work-tree` and none of the job's configuration.
//!
//! The result covers edits, new and deleted files and anything the job
//! committed, as one patch against the commit the workspace was cloned at.
//! Files the repository's `.gitignore` excludes are left out.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use mito_proto::{ChangeSummary, JobChanges};

use crate::linuxbox::BoxConfig;
use crate::platform;

/// Largest patch kept. Bigger ones are reported by their summary and stat.
pub const PATCH_LIMIT: usize = 4 << 20;

const GIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Where the worker keeps its own record of each job's starting files.
pub fn snapshots_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("snapshots")
}

/// A job's starting files, recorded before any of its code ran.
pub struct Baseline {
    git_dir: PathBuf,
    tree: String,
    base: Option<String>,
    /// The phone's Linux box, whose git does the work: the phone has none.
    inside: Option<BoxConfig>,
}

impl Baseline {
    /// Record `ws`, a fresh clone, for job `job_id`.
    pub async fn record(data_dir: &Path, job_id: &str, ws: &Path, inside: Option<&BoxConfig>) -> Result<Baseline, String> {
        let git_dir = snapshots_dir(data_dir).join(job_id);
        if git_dir.exists() {
            let _ = tokio::fs::remove_dir_all(&git_dir).await;
        }
        tokio::fs::create_dir_all(git_dir.join("info")).await.map_err(|e| format!("cannot create {}: {e}", git_dir.display()))?;
        // Safe to ask the clone itself: nothing but git has written to it yet.
        let base = run(host_or_box(inside, ws, &git_dir, ws, &["rev-parse", "HEAD"])?, "rev-parse", usize::MAX).await.ok().map(|o| String::from_utf8_lossy(&o).trim().to_string());
        let b = Baseline { git_dir, tree: String::new(), base, inside: inside.cloned() };
        run(host_or_box(inside, &b.git_dir, &b.git_dir, ws, &["init", "--quiet", "--bare", &b.record_path()])?, "init", usize::MAX).await?;
        if inside.is_some() {
            // proot stands in for hard links with files of its own.
            let info = b.git_dir.join("info");
            let _ = std::fs::create_dir_all(&info).and_then(|_| std::fs::write(info.join("exclude"), ".l2s.*\n"));
        }
        // A workspace's files are compared byte for byte (see `copies`).
        let _ = tokio::fs::copy(ws.join(".git/info/attributes"), b.git_dir.join("info/attributes")).await;
        b.snap(ws, &["add", "--all"], usize::MAX).await?;
        let tree = String::from_utf8_lossy(&b.snap(ws, &["write-tree"], usize::MAX).await?).trim().to_string();
        Ok(Baseline { tree, ..b })
    }

    /// Compare `ws` now with the record. Consumes the record.
    pub async fn collect(self, ws: &Path) -> Result<JobChanges, String> {
        let r = self.compare(ws).await;
        let _ = tokio::fs::remove_dir_all(&self.git_dir).await;
        r
    }

    async fn compare(&self, ws: &Path) -> Result<JobChanges, String> {
        self.snap(ws, &["add", "--all"], usize::MAX).await?;
        let diff = |extra: &'static [&'static str]| {
            let mut a = vec!["diff", "--cached", "--no-color", "--no-ext-diff", "--no-textconv"];
            a.extend_from_slice(extra);
            a.push(&self.tree);
            a.push("--");
            a
        };
        let numstat = self.snap(ws, &diff(&["--numstat"]), usize::MAX).await?;
        let summary = summarize(&String::from_utf8_lossy(&numstat));
        if summary.is_empty() {
            return Ok(JobChanges { base: self.base.clone(), summary, ..Default::default() });
        }
        let stat = String::from_utf8_lossy(&self.snap(ws, &diff(&["--stat=100"]), usize::MAX).await?).into_owned();
        let patch = self.snap(ws, &diff(&["--binary", "--full-index"]), PATCH_LIMIT).await?;
        let mut changes = JobChanges { base: self.base.clone(), summary, stat, ..Default::default() };
        if patch.len() > PATCH_LIMIT {
            changes.summary.too_large = true;
        } else {
            match String::from_utf8(patch) {
                Ok(p) => changes.patch = p,
                Err(e) => {
                    use base64::Engine;
                    changes.patch = base64::engine::general_purpose::STANDARD.encode(e.into_bytes());
                    changes.base64 = true;
                }
            }
        }
        Ok(changes)
    }

    /// git on our own repository, with `ws` as its working tree.
    async fn snap(&self, ws: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
        let git_dir = format!("--git-dir={}", self.record_path());
        let work_tree = format!("--work-tree={}", if self.inside.is_some() { "/workspace".to_string() } else { ws.display().to_string() });
        let mut a: Vec<&str> = vec![&git_dir, &work_tree, "-c", "core.safecrlf=false", "-c", "core.quotepath=false", "-c", "core.fsmonitor=false"];
        a.extend_from_slice(args);
        run(host_or_box(self.inside.as_ref(), &self.git_dir, &self.git_dir, ws, &a)?, args.first().copied().unwrap_or("git"), limit).await
    }

    /// The record's path as the git that is run sees it.
    fn record_path(&self) -> String {
        if self.inside.is_some() { crate::linuxbox::RECORD.to_string() } else { self.git_dir.display().to_string() }
    }
}

/// `git args`: the device's own, in `cwd`, or the box's, in the workspace.
pub(crate) fn host_or_box(inside: Option<&BoxConfig>, cwd: &Path, record: &Path, ws: &Path, args: &[&str]) -> Result<tokio::process::Command, String> {
    let Some(b) = inside else {
        let mut c = tokio::process::Command::new("git");
        c.args(args).current_dir(cwd);
        return Ok(c);
    };
    let mut c = b.git_command(args, ws, record)?;
    // The box's settings are the jobs' to write.
    c.current_dir(ws).env("GIT_CONFIG_GLOBAL", "/dev/null");
    Ok(c)
}

/// Files and lines from `git diff --numstat` (binary files count as a file).
fn summarize(numstat: &str) -> ChangeSummary {
    let mut s = ChangeSummary::default();
    for line in numstat.lines().filter(|l| !l.trim().is_empty()) {
        let mut f = line.split('\t');
        s.files += 1;
        s.insertions += f.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        s.deletions += f.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
    }
    s
}

/// Run git and return its output, reading at most `limit + 1` bytes of it.
pub(crate) async fn run(mut c: tokio::process::Command, what: &str, limit: usize) -> Result<Vec<u8>, String> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Only the user's own settings apply, never a repository's.
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .kill_on_drop(true);
    platform::prepare(&mut c);
    let work = async {
        let mut child = c.spawn().map_err(|e| format!("git is not available: {e}"))?;
        let mut out = Vec::new();
        let mut stdout = child.stdout.take().expect("piped");
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stdout.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() > limit {
                // Enough to know it is too big; don't hold the rest in memory.
                let _ = child.kill().await;
                return Ok(out);
            }
        }
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err).await;
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if status.success() { Ok(out) } else { Err(format!("git {what} failed: {}", err.trim())) }
    };
    match tokio::time::timeout(GIT_TIMEOUT, work).await {
        Ok(r) => r,
        Err(_) => Err(format!("git {what} timed out")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_sums_lines_and_counts_binary_files() {
        let s = summarize("2\t1\ta.txt\n0\t1\tgone.txt\n-\t-\timg.png\n");
        assert_eq!((s.files, s.insertions, s.deletions), (3, 2, 2));
        assert!(summarize("").is_empty());
    }

    fn sh(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    #[tokio::test]
    async fn records_edits_new_deleted_and_committed_files_but_not_ignored_ones() {
        let root = std::env::temp_dir().join(format!("mito-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (src, ws, data) = (root.join("src"), root.join("ws"), root.join("data"));
        std::fs::create_dir_all(&src).unwrap();
        sh(&src, &["init", "-q"]);
        std::fs::write(src.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(src.join("gone.txt"), "x\n").unwrap();
        std::fs::write(src.join(".gitignore"), "build/\n").unwrap();
        sh(&src, &["add", "-A"]);
        sh(&src, &["commit", "-qm", "base"]);
        sh(&root, &["clone", "-q", "src", "ws"]);

        let b = Baseline::record(&data, "job1", &ws, None).await.unwrap();
        assert!(b.base.as_deref().is_some_and(|h| h.len() == 40));

        // The job: edits, deletes, adds, builds, commits, and plants a command
        // in the workspace's git config that must never run.
        std::fs::write(ws.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::remove_file(ws.join("gone.txt")).unwrap();
        std::fs::write(ws.join("new.txt"), "new\n").unwrap();
        std::fs::create_dir_all(ws.join("build")).unwrap();
        std::fs::write(ws.join("build/out"), "junk").unwrap();
        sh(&ws, &["commit", "-qam", "agent"]);
        std::fs::write(ws.join("new.txt"), "new\nmore\n").unwrap();
        let marker = root.join("pwned");
        sh(&ws, &["config", "core.fsmonitor", &format!("touch '{}'", marker.display().to_string().replace('\\', "/"))]);

        let c = b.collect(&ws).await.unwrap();
        assert_eq!((c.summary.files, c.summary.insertions, c.summary.deletions), (3, 4, 2), "{c:?}");
        assert!(c.stat.contains("new.txt") && !c.stat.contains("build"), "{}", c.stat);
        assert!(!c.base64 && c.patch.contains("+TWO"), "{}", c.patch);
        assert!(!marker.exists(), "the workspace's git config ran a command");
        assert!(!snapshots_dir(&data).join("job1").exists(), "the record is removed after use");

        // The patch applies to the original repository.
        std::fs::write(root.join("p.diff"), &c.patch).unwrap();
        sh(&src, &["apply", "../p.diff"]);
        assert_eq!(std::fs::read_to_string(src.join("new.txt")).unwrap(), "new\nmore\n");
        assert!(!src.join("gone.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn an_untouched_workspace_has_no_changes() {
        let root = std::env::temp_dir().join(format!("mito-changes-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        sh(&ws, &["init", "-q"]);
        std::fs::write(ws.join("a.txt"), "a\n").unwrap();
        sh(&ws, &["add", "-A"]);
        sh(&ws, &["commit", "-qm", "base"]);
        let b = Baseline::record(&root.join("data"), "job2", &ws, None).await.unwrap();
        let c = b.collect(&ws).await.unwrap();
        assert!(c.summary.is_empty() && c.patch.is_empty(), "{c:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
