//! End-to-end: a real coordinator (HTTP + WebSocket on localhost) and several
//! simulated devices, each a full worker with its own state directory.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mito_coordinator::{Config, Coordinator, spawn_local};
use mito_proto::{AgentRequest, Job, JobKind, JobSpec, JobState, Platform, Stream};
use mito_worker::telemetry::{Policy, Simulation};
use mito_worker::{Control, Settings, Sharing, WorkerConfig, WorkerHandle};

const TOKEN: &str = "test-token-0123456789";
const STRESS: &str = env!("CARGO_BIN_EXE_mito-worker");

struct Cluster {
    c: Arc<Coordinator>,
    url: String,
    dirs: Vec<PathBuf>,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for d in &self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

async fn cluster(grace_ms: i64) -> Cluster {
    let _ = tracing_subscriber::fmt().with_env_filter("warn").with_test_writer().try_init();
    let config = Config { admin_token: Some(TOKEN.into()), heartbeat_ms: 300, orphan_grace_ms: grace_ms, ..Config::default() };
    let (c, url) = spawn_local(config).await.unwrap();
    Cluster { c, url, dirs: vec![] }
}

impl Cluster {
    fn device(&mut self, name: &str, mem_mb: u64) -> WorkerConfig {
        let dir = std::env::temp_dir().join(format!("mito-test-{}-{name}", mito_proto::new_id()));
        self.dirs.push(dir.clone());
        let mut cfg = WorkerConfig::new(dir);
        cfg.coordinator = Some(self.url.clone());
        cfg.token = Some(TOKEN.into());
        cfg.name = Some(name.into());
        cfg.device_id = Some(format!("dev-{name}"));
        cfg.reserve_mb = Some(0);
        cfg.docker = false;
        // Its agents are stand-ins with no login; jobs must still reach them.
        cfg.check_sign_in = false;
        cfg.sim = Simulation { mem_mb: Some(mem_mb), cpus: Some(4), ..Default::default() };
        cfg.policy = Policy { min_battery: 20.0, only_when_charging: false };
        cfg
    }

    async fn start(&mut self, cfg: WorkerConfig) -> WorkerHandle {
        let id = cfg.device_id.clone().unwrap();
        let h = mito_worker::spawn(cfg);
        let c = self.c.clone();
        wait("device online", 10, || c.device(&id).is_some_and(|d| d.online)).await;
        h
    }

    async fn finished(&self, id: &str, secs: u64) -> Job {
        let c = self.c.clone();
        wait(&format!("job {id} to finish"), secs, || c.job(id).is_some_and(|j| j.state.is_terminal())).await;
        self.c.job(id).unwrap()
    }

    async fn state(&self, id: &str, state: JobState, secs: u64) -> Job {
        let c = self.c.clone();
        let end = Instant::now() + Duration::from_secs(secs);
        while !c.job(id).is_some_and(|j| j.state == state) {
            if Instant::now() >= end {
                let j = c.job(id);
                panic!(
                    "timed out waiting for job {id} to be {state:?}: it is {:?} ({:?}); devices: {:?}",
                    j.as_ref().map(|j| j.state),
                    j.as_ref().and_then(|j| j.pending_reason.clone().or(j.error.clone())),
                    c.devices().iter().map(|d| (d.info.name.clone(), d.resources.mem_available_mb, d.schedulable_mb)).collect::<Vec<_>>()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.c.job(id).unwrap()
    }

    fn output(&self, id: &str) -> String {
        self.c
            .logs(id, None, 10_000)
            .unwrap()
            .into_iter()
            .filter(|c| c.stream != Stream::System)
            .map(|c| c.data)
            .collect()
    }
}

async fn wait(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn stress(mb: u64, secs: u64, reserve_mb: u64) -> JobSpec {
    let mut s = JobSpec::new(JobKind::Command {
        program: STRESS.into(),
        args: vec!["stress".into(), "--mb".into(), mb.to_string(), "--secs".into(), secs.to_string()],
    });
    s.resources.mem_mb = reserve_mb;
    s
}

fn ramp(mut s: JobSpec, secs: u64) -> JobSpec {
    if let JobKind::Command { args, .. } = &mut s.kind {
        args.extend(["--ramp-secs".into(), secs.to_string()]);
    }
    s
}

fn ticks(k: &Cluster, id: &str) -> usize {
    k.output(id).matches("tick ").count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pauses_and_resumes_a_job_on_another_device() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let w = k.start(cfg).await;

    let mut spec = JobSpec::new(JobKind::Command {
        program: STRESS.into(),
        args: ["stress", "--mb", "1", "--secs", "60", "--tick-ms", "100"].map(String::from).to_vec(),
    });
    spec.limits.timeout_secs = Some(4);
    let job = k.c.submit(spec).unwrap();
    k.state(&job.id, JobState::Running, 10).await;
    wait("first ticks", 10, || ticks(&k, &job.id) >= 3).await;
    let started = Instant::now();

    k.c.set_paused(&job.id, true).unwrap();
    k.state(&job.id, JobState::Paused, 5).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let frozen_at = ticks(&k, &job.id);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(ticks(&k, &job.id) <= frozen_at + 1, "a paused job kept running");
    // A paused job keeps its memory but gives back its CPU.
    let reserved = k.c.device("laptop").unwrap().reserved_mb;
    assert_eq!(reserved, 256);

    // Still paused after the device's connection drops and comes back.
    w.ctl.send(Control::Disconnect(Duration::from_millis(800))).unwrap();
    k.state(&job.id, JobState::Orphaned, 5).await;
    k.state(&job.id, JobState::Paused, 10).await;
    assert!(k.c.set_paused(&job.id, true).is_ok(), "pausing a paused job is a no-op");

    // Paused well past its 4 s timeout: the clock only counts running time.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(k.c.job(&job.id).unwrap().state, JobState::Paused);
    k.c.set_paused(&job.id, false).unwrap();
    k.state(&job.id, JobState::Running, 5).await;
    wait("ticks after resume", 5, || ticks(&k, &job.id) > frozen_at + 3).await;

    let done = k.finished(&job.id, 15).await;
    assert_eq!(done.state, JobState::TimedOut, "{done:?}");
    assert!(started.elapsed() > Duration::from_secs(6), "the timeout counted paused time");
    assert!(k.c.set_paused(&job.id, true).is_err(), "a finished job cannot be paused");
}

fn all_logs(k: &Cluster, id: &str) -> String {
    k.c.logs(id, None, 10_000).unwrap().into_iter().map(|c| c.data).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn honours_what_each_device_shares_and_applies_changes_live() {
    let mut k = cluster(30_000).await;
    // "big" has the most memory but its owner shares only 600 MB; "small"
    // shares all of its 1400 MB.
    let mut big = k.device("big", 4000);
    big.sharing.mem_mb = Some(600);
    let small = k.device("small", 1400);
    let w_big = k.start(big).await;
    let w_small = k.start(small).await;
    let c = k.c.clone();
    wait("share reported", 5, || c.device("big").is_some_and(|d| d.resources.share.mem_mb == Some(600))).await;
    assert_eq!(k.c.device("big").unwrap().schedulable_mb, 600);

    // Three 500 MB jobs: two fit on "small", only one within big's share.
    let jobs: Vec<Job> = (0..3).map(|_| k.c.submit(stress(1, 8, 500)).unwrap()).collect();
    let mut on: HashMap<String, usize> = HashMap::new();
    for j in &jobs {
        *on.entry(k.state(&j.id, JobState::Running, 15).await.device_id.unwrap()).or_default() += 1;
    }
    assert_eq!((on.get("dev-small"), on.get("dev-big")), (Some(&2), Some(&1)), "{on:?}");
    let fourth = k.c.submit(stress(1, 2, 500)).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let waiting = k.c.job(&fourth.id).unwrap();
    assert_eq!(waiting.state, JobState::Queued);
    assert!(waiting.pending_reason.as_deref().unwrap_or("").contains("waiting for 500 MB"), "{waiting:?}");

    // The owner moves big's slider to 2 GB: the waiting job goes there now.
    let more = Sharing { mem_mb: Some(2000), ..Default::default() };
    w_big.ctl.send(Control::Reconfigure(Settings { sharing: Some(more), ..Default::default() })).unwrap();
    let placed = k.state(&fourth.id, JobState::Running, 10).await;
    assert_eq!(placed.device_id.as_deref(), Some("dev-big"));

    // Pausing sharing on "small": new work for it waits, and says why.
    let paused = Sharing { paused: true, ..Default::default() };
    w_small.ctl.send(Control::Reconfigure(Settings { sharing: Some(paused), ..Default::default() })).unwrap();
    wait("small paused", 5, || c.device("small").is_some_and(|d| !d.resources.accepting)).await;
    let mut pinned = stress(1, 1, 100);
    pinned.placement.device = Some("small".into());
    let pinned = k.c.submit(pinned).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let p = k.c.job(&pinned.id).unwrap();
    assert!(p.pending_reason.as_deref().unwrap_or("").contains("sharing is paused"), "{p:?}");
    w_small.ctl.send(Control::Reconfigure(Settings { sharing: Some(Sharing::default()), ..Default::default() })).unwrap();
    assert_eq!(k.finished(&pinned.id, 20).await.state, JobState::Succeeded);

    // Fewer job slots is a new device description: the worker reconnects,
    // and its running jobs carry on.
    w_big.ctl.send(Control::Reconfigure(Settings { max_jobs: Some(1), ..Default::default() })).unwrap();
    wait("slots updated", 10, || c.device("big").is_some_and(|d| d.online && d.info.max_concurrent_jobs == 1)).await;
    for j in jobs.iter().chain([&fourth]) {
        assert_eq!(k.finished(&j.id, 30).await.state, JobState::Succeeded);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_settings_file_changes_a_running_worker() {
    // The phone app: picking an amount while sharing used to do nothing until
    // the worker next restarted.
    let mut k = cluster(30_000).await;
    let cfg = k.device("phone", 3000);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    let file = cfg.data_dir.join("settings.json");
    std::fs::write(&file, r#"{"share_mem_mb":300,"min_battery":0.0,"only_charging":false,"remote_share":true}"#).unwrap();
    let w = k.start(cfg).await;
    tokio::spawn(mito_worker::settings_file::watch(file.clone(), w.ctl.clone()));
    let c = k.c.clone();
    wait("first look applies the file", 10, || c.device("phone").is_some_and(|d| d.resources.share.mem_mb == Some(300))).await;

    let running = k.c.submit(stress(1, 8, 200)).unwrap();
    k.state(&running.id, JobState::Running, 15).await;
    let waiting = k.c.submit(stress(1, 1, 500)).unwrap();
    std::fs::write(&file, r#"{"share_mem_mb":2000,"min_battery":0.0,"only_charging":false,"remote_share":false}"#).unwrap();
    wait("new limit", 10, || c.device("phone").is_some_and(|d| d.online && d.resources.share.mem_mb == Some(2000) && !d.info.remote_share)).await;
    assert_eq!(k.finished(&waiting.id, 20).await.state, JobState::Succeeded);

    // Back to automatic; the job that was running all along carried on.
    std::fs::write(&file, r#"{"share_mem_mb":0,"min_battery":0.0,"only_charging":false,"remote_share":false}"#).unwrap();
    wait("no limit", 10, || c.device("phone").is_some_and(|d| d.resources.share.mem_mb.is_none())).await;
    let done = k.finished(&running.id, 30).await;
    assert_eq!((done.state, done.attempt), (JobState::Succeeded, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stops_the_job_that_pushes_a_device_over_its_share() {
    let mut k = cluster(30_000).await;
    let mut cfg = k.device("box", 4000);
    cfg.sharing.mem_mb = Some(300);
    let _w = k.start(cfg).await;

    // Both reserve 100 MB. One stays within it; the other keeps growing.
    let calm = k.c.submit(stress(40, 20, 100)).unwrap();
    k.state(&calm.id, JobState::Running, 10).await;
    let greedy = k.c.submit(ramp(stress(400, 20, 100), 8)).unwrap();

    let g = k.finished(&greedy.id, 30).await;
    assert_eq!(g.state, JobState::MemoryExceeded, "{g:?}");
    assert!(all_logs(&k, &greedy.id).contains("over the 300 MB this device shares"));
    // The well-behaved job is untouched.
    assert_eq!(k.c.job(&calm.id).unwrap().state, JobState::Running);
    k.c.cancel(&calm.id).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_kernel_caps_a_sudden_memory_spike() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("box", 4000);
    let _w = k.start(cfg).await;

    // Grabs far more than its 150 MB limit at once, faster than the
    // once-a-second sampler can react. On Windows the job's Job Object (a
    // commit limit, with headroom for runtimes that reserve address space)
    // stops it at the kernel cap; elsewhere the sampler stops it a moment later.
    let cap = mito_worker::platform::kernel_cap_mb(150);
    let grab = cap + 400;
    let mut spike = stress(grab, 30, 100);
    spike.limits.max_mem_mb = Some(150);
    let spike = k.c.submit(spike).unwrap();
    let done = k.finished(&spike.id, 30).await;
    assert_eq!(done.state, JobState::MemoryExceeded, "{done:?}");
    if cfg!(windows) {
        // On a loaded machine the sampler can win the race and stop it first;
        // either way it must never have held more than the kernel cap.
        let logs = all_logs(&k, &spike.id);
        assert!(logs.contains(&format!("kernel memory cap of {cap} MB")) || logs.contains("over its 150 MB limit"), "{logs}");
        let most_held = logs
            .lines()
            .filter_map(|l| l.strip_prefix("holding ")?.strip_suffix(" MB")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        assert!(most_held <= cap, "held {most_held} MB, over the {cap} MB kernel cap: {logs}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_git_job_reports_what_it_changed() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let _w = k.start(cfg).await;

    // A repository to clone, made with the system git.
    let repo = std::env::temp_dir().join(format!("mito-changes-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("README"), "hello\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);

    let script = if cfg!(windows) { "echo added> NEW.txt" } else { "echo added > NEW.txt" };
    let mut spec = JobSpec::shell(script);
    spec.workspace = mito_proto::WorkspaceSpec::Git { url: repo.display().to_string(), rev: None };
    let job = k.c.submit(spec).unwrap();
    let done = k.finished(&job.id, 60).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?} {}", all_logs(&k, &job.id));
    let summary = done.changes.clone().expect("a git job reports its changes");
    assert_eq!((summary.files, summary.insertions, summary.deletions), (1, 1, 0), "{summary:?}");
    let changes = k.c.changes(&job.id).unwrap().unwrap();
    assert!(changes.patch.contains("+++ b/NEW.txt") && changes.patch.contains("+added"), "{}", changes.patch);
    assert!(changes.base.as_deref().is_some_and(|b| b.len() == 40));
    assert!(all_logs(&k, &job.id).contains("changes: 1 file changed, +1 -0"));

    // A job in a plain workspace has no change record.
    let plain = k.c.submit(JobSpec::shell("echo hi")).unwrap();
    let plain = k.finished(&plain.id, 30).await;
    assert!(plain.changes.is_none() && k.c.changes(&plain.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleaning_through_the_api_frees_a_finished_workspace() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let data = cfg.data_dir.clone();
    let _w = k.start(cfg).await;

    let job = k.c.submit(JobSpec::shell(if cfg!(windows) { "echo x> big.bin" } else { "head -c 3000000 /dev/zero > big.bin" })).unwrap();
    let done = k.finished(&job.id, 60).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    let ws = data.join("workspaces").join(&job.id);
    assert!(ws.exists(), "the finished job's folder is kept for a while");

    // A dry run says what would go and deletes nothing.
    let req = mito_proto::CleanRequest { kinds: vec![mito_proto::CleanKind::Workspaces], dry_run: true };
    let r = k.c.clean_device("dev-laptop", req, Duration::from_secs(20)).await.unwrap().expect("the worker answers");
    assert!(ws.exists());
    assert!(r.items.iter().any(|i| i.kind == mito_proto::CleanKind::Workspaces));

    // A folder that changed moments ago is left alone (a job may have just
    // started there); once it has been still for a while it goes.
    let req = mito_proto::CleanRequest { kinds: vec![mito_proto::CleanKind::Workspaces], dry_run: false };
    let r = k.c.clean_device("dev-laptop", req.clone(), Duration::from_secs(20)).await.unwrap().expect("the worker answers");
    assert!(ws.exists(), "{r:?}");
    tokio::time::sleep(mito_worker::clean::MIN_AGE + Duration::from_secs(1)).await;
    let r = k.c.clean_device("dev-laptop", req, Duration::from_secs(20)).await.unwrap().expect("the worker answers");
    assert!(!ws.exists(), "{r:?}");
    assert!(k.c.clean_device("nope", Default::default(), Duration::from_secs(1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runs_a_shell_job_in_an_isolated_workspace() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let _w = k.start(cfg).await;

    let script = if cfg!(windows) { "echo hello from %MITO_JOB_ID% & cd" } else { "echo hello from $MITO_JOB_ID; pwd" };
    let job = k.c.submit(JobSpec::shell(script)).unwrap();
    let done = k.finished(&job.id, 20).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    assert_eq!(done.exit_code, Some(0));
    assert_eq!(done.device_id.as_deref(), Some("dev-laptop"));
    let out = k.output(&job.id);
    assert!(out.contains(&format!("hello from {}", job.id)), "{out}");
    // The working directory is the job's own workspace.
    assert!(out.contains("workspaces") && out.lines().any(|l| l.trim().ends_with(&job.id)), "{out}");

    let failing = k.c.submit(JobSpec::shell("exit 3")).unwrap();
    let done = k.finished(&failing.id, 20).await;
    assert_eq!(done.state, JobState::Failed);
    assert_eq!(done.exit_code, Some(3));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spreads_jobs_by_free_memory_and_queues_when_full() {
    let mut k = cluster(30_000).await;
    let (a, b, c) = (k.device("big-a", 1200), k.device("big-b", 1200), k.device("phone", 500));
    let _wa = k.start(a).await;
    let _wb = k.start(b).await;
    let _wc = k.start(c).await;

    let jobs: Vec<Job> = (0..5).map(|_| k.c.submit(stress(1, 4, 500)).unwrap()).collect();
    for j in &jobs {
        k.state(&j.id, JobState::Running, 15).await;
    }
    let mut per_device: HashMap<String, usize> = HashMap::new();
    for j in &jobs {
        *per_device.entry(k.c.job(&j.id).unwrap().device_id.unwrap()).or_default() += 1;
    }
    assert_eq!(per_device.get("dev-big-a"), Some(&2), "{per_device:?}");
    assert_eq!(per_device.get("dev-big-b"), Some(&2), "{per_device:?}");
    assert_eq!(per_device.get("dev-phone"), Some(&1), "{per_device:?}");

    // Everything is full: the sixth waits, and says why.
    let extra = k.c.submit(stress(1, 1, 500)).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let waiting = k.c.job(&extra.id).unwrap();
    assert_eq!(waiting.state, JobState::Queued);
    assert!(waiting.pending_reason.unwrap().contains("waiting for 500 MB"));

    // Too big for any device: explained, not silently stuck.
    let huge = k.c.submit(stress(1, 1, 5000)).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(k.c.job(&huge.id).unwrap().pending_reason.unwrap().contains("largest device"));
    k.c.cancel(&huge.id).unwrap();

    // Capacity frees up and the queued job runs.
    let done = k.finished(&extra.id, 30).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    for j in &jobs {
        assert_eq!(k.finished(&j.id, 30).await.state, JobState::Succeeded);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enforces_memory_limits_timeouts_and_cancellation() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("box", 4000);
    let _w = k.start(cfg).await;

    let mut hog = stress(400, 30, 100);
    hog.limits.max_mem_mb = Some(150);
    if let JobKind::Command { args, .. } = &mut hog.kind {
        args.extend(["--ramp-secs".into(), "3".into()]);
    }
    let hog = k.c.submit(hog).unwrap();

    let mut slow = stress(1, 60, 50);
    slow.limits.timeout_secs = Some(2);
    let slow = k.c.submit(slow).unwrap();

    let doomed = k.c.submit(stress(1, 60, 50)).unwrap();
    k.state(&doomed.id, JobState::Running, 10).await;
    k.c.cancel(&doomed.id).unwrap();

    let hog = k.finished(&hog.id, 30).await;
    assert_eq!(hog.state, JobState::MemoryExceeded, "{hog:?}");
    assert!(hog.peak_mem_mb.unwrap() > 150);
    assert_eq!(k.finished(&slow.id, 20).await.state, JobState::TimedOut);
    assert_eq!(k.finished(&doomed.id, 20).await.state, JobState::Cancelled);

    // The device's capacity is released afterwards.
    let c = k.c.clone();
    wait("capacity released", 5, || c.device("box").unwrap().reserved_mb == 0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_a_network_drop_and_reattaches_running_jobs() {
    let mut k = cluster(20_000).await;
    let cfg = k.device("laptop", 4000);
    let w = k.start(cfg).await;

    let job = k.c.submit(stress(1, 4, 100)).unwrap();
    k.state(&job.id, JobState::Running, 10).await;

    w.ctl.send(Control::Disconnect(Duration::from_millis(1500))).unwrap();
    let orphan = k.state(&job.id, JobState::Orphaned, 10).await;
    assert!(orphan.pending_reason.unwrap().contains("disconnected"));

    // The worker comes back by itself and the job is still its own.
    k.state(&job.id, JobState::Running, 15).await;
    let done = k.finished(&job.id, 20).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    assert_eq!(done.attempt, 1);
    assert!(k.output(&job.id).contains("done"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reruns_jobs_elsewhere_when_a_device_stays_gone() {
    let mut k = cluster(1_000).await;
    let cfg = k.device("flaky", 4000);
    let flaky = k.start(cfg).await;

    let job = k.c.submit(stress(1, 3, 100)).unwrap();
    k.state(&job.id, JobState::Running, 10).await;

    let cfg = k.device("steady", 4000);
    let _steady = k.start(cfg).await;
    flaky.ctl.send(Control::Disconnect(Duration::from_secs(6))).unwrap();

    let done = k.finished(&job.id, 30).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    assert_eq!(done.attempt, 2);
    assert_eq!(done.device_id.as_deref(), Some("dev-steady"));

    // When the flaky device returns, it is told to drop its stale copy.
    let c = k.c.clone();
    wait("flaky back", 20, || c.device("flaky").is_some_and(|d| d.online)).await;
    assert!(k.c.device("flaky").unwrap().running_jobs.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn respects_battery_policy_and_placement() {
    let mut k = cluster(30_000).await;
    let mut phone = k.device("phone", 6000);
    phone.sim.platform = Some(Platform::Android);
    phone.sim.battery = Some(10.0);
    let _p = k.start(phone).await;
    let laptop = k.device("laptop", 6000);
    let _l = k.start(laptop).await;

    let mut s = JobSpec::shell("echo hi");
    s.placement.platform = Some(Platform::Android);
    let pinned = k.c.submit(s).unwrap();
    let anywhere = k.c.submit(JobSpec::shell("echo hi")).unwrap();

    let done = k.finished(&anywhere.id, 20).await;
    assert_eq!(done.device_id.as_deref(), Some("dev-laptop"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let waiting = k.c.job(&pinned.id).unwrap();
    assert_eq!(waiting.state, JobState::Queued);
    assert!(waiting.pending_reason.unwrap().contains("battery 10%"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runs_coding_agents_with_their_cli_conventions() {
    let mut k = cluster(30_000).await;
    let mut cfg = k.device("dev", 4000);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    // A stand-in for the real `claude` CLI that echoes how it was called.
    let fake = if cfg!(windows) {
        let p = cfg.data_dir.join("fake-claude.cmd");
        std::fs::write(&p, "@echo off\r\necho agent args: %*\r\n").unwrap();
        p
    } else {
        let p = cfg.data_dir.join("fake-claude");
        std::fs::write(&p, "#!/bin/sh\necho \"agent args: $*\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    cfg.agents = vec![("claude".into(), fake)];
    // The mito tools the cell is given: any file will do, nothing runs it here. Without
    // one the worker looks next to the test program and on PATH, which differs by machine.
    let mito = cfg.data_dir.join(if cfg!(windows) { "mito.exe" } else { "mito" });
    std::fs::write(&mito, "").unwrap();
    cfg.mito = Some(mito);
    let _w = k.start(cfg).await;
    assert!(k.c.device("dev").unwrap().info.agents.iter().any(|a| a.kind == "claude"));

    let req = AgentRequest {
        agent: "claude".into(),
        prompt: "summarise the repo".into(),
        args: vec!["--output-format".into(), "json".into()],
        device: None,
        repo: None,
        mem_mb: Some(300),
        timeout_secs: Some(60),
        env: Default::default(),
        unset_env: vec![],
    };
    let job = k.c.submit(req.into_spec()).unwrap();
    let done = k.finished(&job.id, 20).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    let out = k.output(&job.id);
    // It runs as a cell: the mito tools wired in and a brief, the caller's own args after.
    // It may edit its own workspace too. cmd echoes quotes around some arguments.
    let plain = out.replace('"', "");
    assert!(plain.contains("agent args: -p --allowedTools=Edit(./**) --append-system-prompt "), "{out}");
    assert!(plain.contains("--mcp-config ") && plain.contains("--allowedTools=mcp__mito"), "{out}");
    assert!(out.contains(&format!("Run: run-{}.", job.id)), "{out}");
    // cmd echoes the quotes around the prompt; a Unix shell has already taken them off.
    let prompt = if cfg!(windows) { "\"summarise the repo\"" } else { "summarise the repo" };
    assert!(out.contains(&format!("--output-format json -- {prompt}")), "{out}");

    // An agent no device has stays queued with a reason.
    let mut codex = JobSpec::new(JobKind::Agent { agent: "nonexistent-agent".into(), prompt: "x".into(), args: vec![] });
    codex.resources.mem_mb = 100;
    let j = k.c.submit(codex).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(k.c.job(&j.id).unwrap().pending_reason.unwrap().contains("not installed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_continued_agent_job_runs_in_its_parents_workspace() {
    let mut k = cluster(30_000).await;
    let mut cfg = k.device("dev", 4000);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    // A stand-in `claude` that leaves a note on the first run and shows what it sees on the next.
    let fake = if cfg!(windows) {
        let p = cfg.data_dir.join("fake-claude.cmd");
        std::fs::write(&p, "@echo off\r\necho agent args: %*\r\nif exist note.txt (echo saw note) else (echo first> note.txt)\r\n").unwrap();
        p
    } else {
        let p = cfg.data_dir.join("fake-claude");
        std::fs::write(&p, "#!/bin/sh\necho \"agent args: $*\"\nif [ -f note.txt ]; then echo saw note; else echo first > note.txt; fi\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    cfg.agents = vec![("claude".into(), fake)];
    let data = cfg.data_dir.clone();
    let _w = k.start(cfg).await;

    let agent = |prompt: &str| JobSpec::new(JobKind::Agent { agent: "claude".into(), prompt: prompt.into(), args: vec![] });
    let first = k.c.submit(agent("start")).unwrap();
    assert_eq!(k.finished(&first.id, 20).await.state, JobState::Succeeded);
    assert!(!k.output(&first.id).contains("saw note"));

    let mut spec = agent("go on");
    spec.continues = Some(first.id.clone());
    spec.resume_session = Some("sess-1".into());
    let second = k.c.submit(spec).unwrap();
    let done = k.finished(&second.id, 20).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    let out = k.output(&second.id);
    assert!(out.contains("--resume sess-1") && out.contains("saw note"), "{out}");
    // It ran in the first job's folder, not one of its own.
    assert!(!data.join("workspaces").join(&second.id).exists());

    // A third continues the second: the chain shares the one folder.
    let mut spec = agent("and again");
    spec.continues = Some(second.id.clone());
    let third = k.c.submit(spec).unwrap();
    assert_eq!(k.finished(&third.id, 20).await.state, JobState::Succeeded);
    assert!(k.output(&third.id).contains("saw note"));

    // Once the folder is gone, a continuation says so instead of starting fresh.
    std::fs::remove_dir_all(data.join("workspaces").join(&first.id)).unwrap();
    let mut spec = agent("too late");
    spec.continues = Some(third.id.clone());
    let lost = k.c.submit(spec).unwrap();
    let done = k.finished(&lost.id, 20).await;
    assert_eq!(done.state, JobState::Failed, "{done:?}");
    assert!(done.error.unwrap().contains(&format!("the workspace of {} is gone from this device (cleaned?)", third.id)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairs_with_a_code_and_refuses_bad_tokens() {
    let mut k = cluster(30_000).await;
    let (code, _) = k.c.new_pairing_code(mito_proto::Role::Worker);
    let mut cfg = k.device("new-phone", 3000);
    cfg.token = None;
    cfg.pair_code = Some(code.clone());
    let token_file = cfg.data_dir.join("token");
    let _w = k.start(cfg).await;
    let saved = std::fs::read_to_string(&token_file).unwrap();
    assert_eq!(k.c.token_role(&saved), Some(mito_proto::Role::Worker));
    // Codes are single use.
    assert!(k.c.pair(&code, "again").is_err());

    let mut bad = k.device("intruder", 3000);
    bad.token = Some("wrong".into());
    let h = mito_worker::spawn(bad);
    let res = tokio::time::timeout(Duration::from_secs(10), h.task).await.unwrap().unwrap();
    assert!(res.unwrap_err().to_string().contains("invalid token"));
    assert!(k.c.device("intruder").is_none());
}

/// Talks to the real Claude Code CLI. Run with `cargo test -- --ignored`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn real_claude_code_agent() {
    let mut k = cluster(30_000).await;
    let mut cfg = k.device("real", 8000);
    cfg.sim = Simulation::default();
    let _w = k.start(cfg).await;
    let mut spec = AgentRequest {
        agent: "claude".into(),
        prompt: "Reply with exactly the word PONG and nothing else.".into(),
        args: vec![],
        device: None,
        repo: None,
        mem_mb: Some(512),
        timeout_secs: Some(180),
        env: Default::default(),
        // Use the CLI's own login rather than whatever key the test shell has.
        unset_env: vec!["ANTHROPIC_API_KEY".into()],
    }
    .into_spec();
    spec.max_retries = 0;
    let job = k.c.submit(spec).unwrap();
    let done = k.finished(&job.id, 200).await;
    println!("{}", k.output(&job.id));
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    assert!(k.output(&job.id).contains("PONG"));
}

fn probe(pty: bool) -> JobSpec {
    let mut s = JobSpec::new(JobKind::Command { program: STRESS.into(), args: vec!["tty-probe".into()] });
    s.pty = pty.then_some(mito_proto::PtySize { cols: 100, rows: 30 });
    s.max_retries = 0;
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pty_job_sees_a_terminal() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let _w = k.start(cfg).await;

    // Without a terminal its stdin is empty, so it ends by itself.
    let plain = k.c.submit(probe(false)).unwrap();
    let job = k.c.submit(probe(true)).unwrap();
    k.state(&job.id, JobState::Running, 20).await;
    wait("the probe's first line", 20, || k.output(&job.id).contains("stdout_tty=")).await;
    let out = k.output(&job.id);
    assert!(out.contains("stdin_tty=true stdout_tty=true"), "{out}");
    k.c.job_input(&job.id, "quit\r".into()).unwrap();
    assert_eq!(k.finished(&job.id, 20).await.state, JobState::Succeeded);

    k.c.job_input(&plain.id, "x".into()).unwrap_err();
    k.finished(&plain.id, 20).await;
    let out = k.output(&plain.id);
    assert!(out.contains("stdin_tty=false stdout_tty=false"), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn input_reaches_a_running_pty_job() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let _w = k.start(cfg).await;

    let job = k.c.submit(probe(true)).unwrap();
    k.state(&job.id, JobState::Running, 20).await;
    wait("the probe to start", 20, || k.output(&job.id).contains("stdout_tty=")).await;
    k.c.job_input(&job.id, "héllo wörld\r".into()).unwrap();
    wait("the echoed line", 20, || k.output(&job.id).contains("got:héllo wörld")).await;
    k.c.job_resize(&job.id, 120, 40).unwrap();
    k.c.job_input(&job.id, "quit\r".into()).unwrap();
    let done = k.finished(&job.id, 20).await;
    assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    // The terminal's own echo of what was typed is part of the output.
    assert!(k.output(&job.id).contains("probe-done"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pty_shell_job_can_be_cancelled() {
    let mut k = cluster(30_000).await;
    let cfg = k.device("laptop", 4000);
    let _w = k.start(cfg).await;

    let mut spec = JobSpec::shell(if cfg!(windows) { "ping -n 60 127.0.0.1" } else { "sleep 60" });
    spec.pty = Some(mito_proto::PtySize { cols: 80, rows: 24 });
    spec.max_retries = 0;
    let job = k.c.submit(spec).unwrap();
    k.state(&job.id, JobState::Running, 20).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    k.c.cancel(&job.id).unwrap();
    let done = k.finished(&job.id, 20).await;
    assert_eq!(done.state, JobState::Cancelled, "{done:?}");
}
