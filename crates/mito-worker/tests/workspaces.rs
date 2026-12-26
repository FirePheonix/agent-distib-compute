//! A workspace end to end: a folder on the main machine, a real coordinator,
//! and devices that work on copies of it and send their changes back.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mito_coordinator::{Config, Coordinator, spawn_local};
use mito_proto::{Job, JobKind, JobSpec, JobState, WorkspaceSpec};
use mito_worker::telemetry::{Policy, Simulation};
use mito_worker::{WorkerConfig, WorkerHandle};
use std::sync::Arc;

const TOKEN: &str = "test-token-0123456789";

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t.invalid", "-c", "core.autocrlf=false"]).args(args).current_dir(dir).status().unwrap();
    assert!(ok.success(), "git {args:?}");
}

async fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A stand-in `claude`: puts its workspace's a.txt, changed, back. Asked to
/// combine it keeps the line that is there and adds one; else it replaces it.
fn agent(tmp: &Path) -> PathBuf {
    if cfg!(windows) {
        let p = tmp.join("claude.cmd");
        // The prompt has newlines, which end a .cmd's arguments: the marker is in the file instead.
        std::fs::write(&p, "@echo off\r\nfindstr /c:\"theirs\" web\\a.txt >nul && (echo and mine>> web\\a.txt) || (timeout /t 0 >nul 2>&1 & ping -n 4 127.0.0.1 >nul & echo mine> web\\a.txt)\r\n").unwrap();
        p
    } else {
        let p = tmp.join("claude");
        std::fs::write(&p, "#!/bin/sh\nif grep -q theirs web/a.txt; then echo and mine >> web/a.txt; else sleep 3; echo mine > web/a.txt; fi\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

async fn device(c: &Arc<Coordinator>, url: &str, tmp: &Path, name: &str) -> WorkerHandle {
    let mut cfg = WorkerConfig::new(tmp.join(name));
    cfg.coordinator = Some(url.into());
    cfg.token = Some(TOKEN.into());
    cfg.name = Some(name.into());
    cfg.device_id = Some(format!("dev-{name}"));
    cfg.reserve_mb = Some(0);
    cfg.docker = false;
    cfg.check_sign_in = false;
    cfg.agents = vec![("claude".into(), agent(tmp))];
    cfg.sim = Simulation { mem_mb: Some(4000), cpus: Some(4), ..Default::default() };
    cfg.policy = Policy { min_battery: 0.0, only_when_charging: false };
    let h = mito_worker::spawn(cfg);
    wait("the device", || c.device(&format!("dev-{name}")).is_some_and(|d| d.online)).await;
    h
}

fn on(device: &str, script: &str) -> JobSpec {
    let mut s = JobSpec::shell(script);
    s.resources.mem_mb = 64;
    s.placement.device = Some(device.into());
    s.workspace = WorkspaceSpec::named("shop");
    s
}

async fn done(c: &Arc<Coordinator>, spec: JobSpec) -> (Job, String) {
    let id = c.submit(spec).unwrap().id;
    wait(&id, || c.job(&id).is_some_and(|j| j.state.is_terminal())).await;
    let log = c.logs(&id, None, 10_000).unwrap().into_iter().map(|l| l.data).collect();
    (c.job(&id).unwrap(), log)
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_work_on_copies_and_their_changes_come_back() {
    let tmp = Tmp(std::env::temp_dir().join(format!("mito-wsp-e2e-{}", mito_proto::new_id())));
    let root = tmp.0.join("folder");
    for p in ["web", "api"] {
        std::fs::create_dir_all(root.join(p)).unwrap();
        git(&root.join(p), &["init", "--quiet", "."]);
        std::fs::write(root.join(p).join("a.txt"), "one\r\ntwo\r\n").unwrap();
        std::fs::write(root.join(p).join(".gitattributes"), "* text=auto\n").unwrap();
        git(&root.join(p), &["add", "."]);
        git(&root.join(p), &["commit", "--quiet", "-m", "x"]);
    }
    std::fs::write(root.join("MITO.md"), "---\nworkspace: shop\n---\n").unwrap();
    std::fs::write(root.join("api/draft.txt"), "not committed").unwrap();

    let config = Config { admin_token: Some(TOKEN.into()), heartbeat_ms: 300, db_path: Some(tmp.0.join("main/mito.db")), ..Config::default() };
    std::fs::create_dir_all(tmp.0.join("main")).unwrap();
    let (c, url) = spawn_local(config).await.unwrap();
    assert!(c.submit(on("phone", "echo")).is_err(), "not a workspace yet");
    c.workspaces.add(root.to_str().unwrap(), false).unwrap();
    let (_a, _b) = (device(&c, &url, &tmp.0, "phone").await, device(&c, &url, &tmp.0, "tablet").await);

    // The phone sees both projects, what isn't committed too, and edits one.
    let cat = if cfg!(windows) { "type" } else { "cat" };
    let sep = if cfg!(windows) { "\\" } else { "/" };
    let (job, log) = done(&c, on("phone", &format!("{cat} api{sep}draft.txt && echo made on the phone> web{sep}new.txt"))).await;
    assert_eq!(job.state, JobState::Succeeded, "{log}");
    assert!(log.contains("workspace shop: copied") && log.contains("not committed"), "{log}");
    let ch = c.changes(&job.id).unwrap().unwrap();
    assert_eq!(ch.summary.files, 1, "{}", ch.stat);
    assert!(ch.patch.contains("web/new.txt"));
    assert!(!root.join("web/new.txt").exists(), "nothing changes until it is applied");
    assert_eq!(c.workspace_changes("shop")[0].applied_ms, None);

    // Applied, it is in the folder, and every device's next job has it.
    c.workspaces.apply("shop", &job.id, ch.patch.as_bytes(), false).unwrap();
    assert!(std::fs::read_to_string(root.join("web/new.txt")).unwrap().starts_with("made on the phone"));
    assert!(c.workspace_changes("shop")[0].applied_ms.is_some());
    let (_, log) = done(&c, on("tablet", &format!("{cat} web{sep}new.txt"))).await;
    assert!(log.contains("workspace shop: copied") && log.contains("made on the phone"), "{log}");

    // The phone only fetches what is new, and nothing when nothing is.
    let (_, log) = done(&c, on("phone", &format!("{cat} web{sep}new.txt"))).await;
    assert!(log.contains("workspace shop: updated") && log.contains("made on the phone"), "{log}");
    let (job, log) = done(&c, on("phone", "echo hi")).await;
    assert!(log.contains("workspace shop: up to date"), "{log}");
    assert!(job.changes.as_ref().is_none_or(|c| c.is_empty()), "Windows line endings are not a change: {:?}", job.changes);

    // A copy that broke is made again.
    std::fs::remove_dir_all(tmp.0.join("phone/copies/shop.git/objects")).unwrap();
    std::fs::write(root.join("web/later.txt"), "later").unwrap();
    let (job, log) = done(&c, on("phone", &format!("{cat} web{sep}later.txt"))).await;
    assert_eq!(job.state, JobState::Succeeded, "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_on_auto_takes_changes_and_has_clashes_combined() {
    let tmp = Tmp(std::env::temp_dir().join(format!("mito-wsp-auto-{}", mito_proto::new_id())));
    let root = tmp.0.join("folder");
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::create_dir_all(tmp.0.join("main")).unwrap();
    std::fs::write(root.join("web/a.txt"), "one\n").unwrap();
    std::fs::write(root.join("MITO.md"), "---\nworkspace: shop\n---\n").unwrap();
    let config = Config { admin_token: Some(TOKEN.into()), heartbeat_ms: 300, db_path: Some(tmp.0.join("main/mito.db")), ..Config::default() };
    let (c, url) = spawn_local(config).await.unwrap();
    c.workspaces.add(root.to_str().unwrap(), false).unwrap();
    let _d = device(&c, &url, &tmp.0, "phone").await;
    let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap_or_default();

    // From before it was on: waits for the user, also afterwards.
    let (old, _) = done(&c, on("phone", "echo old> old.txt")).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    c.workspaces.set_auto("shop", true).unwrap();
    let (job, _) = done(&c, on("phone", "echo hi> hi.txt")).await;
    wait("the change", || read("hi.txt").starts_with("hi")).await;
    let failed = done(&c, on("phone", "echo no> no.txt && exit 3")).await.0;
    assert_eq!(failed.state, JobState::Failed);
    c.workspaces.undo("shop", &job.id, c.changes(&job.id).unwrap().unwrap().patch.as_bytes()).unwrap();

    // While an agent replaces a line, someone else changes that line.
    let mut spec = on("phone", "");
    spec.kind = JobKind::Agent { agent: "claude".into(), prompt: "make it mine".into(), args: vec![] };
    let id = c.submit(spec).unwrap().id;
    wait("the agent", || c.job(&id).unwrap().state == JobState::Running).await;
    std::fs::write(root.join("web/a.txt"), "theirs\n").unwrap();
    wait("both to be in", || read("web/a.txt").contains("theirs") && read("web/a.txt").contains("and mine")).await;
    let note = |id: &str| c.workspaces.notes("shop").get(id).cloned();
    wait("the note", || note(&id).is_some_and(|n| n.combining.is_none())).await;
    assert!(note(&id).unwrap().text.contains("went in combined") && note(&id).unwrap().closed);
    let by = c.workspace_changes("shop")[0].clone();
    assert!(by.applied_ms.is_some() && by.title.starts_with("Combine with newer changes: ") && by.title.contains("make it mine"), "{by:?}");

    // Undone stays undone, a failed job's files stay out, and the old one still waits.
    assert!(!root.join("hi.txt").exists() && !root.join("no.txt").exists() && !root.join("old.txt").exists());
    assert_eq!(c.workspace_changes("shop").iter().find(|x| x.job_id == old.id).unwrap().applied_ms, None);
}
