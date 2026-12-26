//! Shared helpers for the failure-injection tests: a real coordinator on
//! localhost, real in-process workers, wait-until helpers and a tiny HTTP
//! client (the worker crate has no HTTP client dependency).
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use mito_coordinator::{Config, Coordinator, spawn_local};
use mito_proto::{Job, JobKind, JobSpec, JobState, LogChunk, Stream};
use mito_worker::telemetry::{Policy, Simulation};
use mito_worker::{WorkerConfig, WorkerHandle};

pub const TOKEN: &str = "test-token-0123456789";
pub const STRESS: &str = env!("CARGO_BIN_EXE_mito-worker");

pub struct Cluster {
    pub c: Arc<Coordinator>,
    pub url: String,
    pub dirs: Vec<PathBuf>,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for d in &self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

pub fn config(grace_ms: i64) -> Config {
    Config {
        admin_token: Some(TOKEN.into()),
        heartbeat_ms: 300,
        orphan_grace_ms: grace_ms,
        offline_after_ms: 3_000,
        ..Config::default()
    }
}

pub async fn cluster(grace_ms: i64) -> Cluster {
    cluster_with(config(grace_ms)).await
}

pub async fn cluster_with(config: Config) -> Cluster {
    let _ = tracing_subscriber::fmt().with_env_filter("warn").with_test_writer().try_init();
    let (c, url) = spawn_local(config).await.unwrap();
    Cluster { c, url, dirs: vec![] }
}

pub fn device_cfg(url: &str, dirs: &mut Vec<PathBuf>, name: &str, mem_mb: u64) -> WorkerConfig {
    let dir = std::env::temp_dir().join(format!("mito-chaos-{}-{name}", mito_proto::new_id()));
    dirs.push(dir.clone());
    let mut cfg = WorkerConfig::new(dir);
    cfg.coordinator = Some(url.to_string());
    cfg.token = Some(TOKEN.into());
    cfg.name = Some(name.into());
    cfg.device_id = Some(format!("dev-{name}"));
    cfg.reserve_mb = Some(0);
    cfg.docker = false;
    // Stand-in agents have no login; jobs must still reach them.
    cfg.check_sign_in = false;
    cfg.sim = Simulation { mem_mb: Some(mem_mb), cpus: Some(4), ..Default::default() };
    cfg.policy = Policy { min_battery: 20.0, only_when_charging: false };
    cfg
}

impl Cluster {
    pub fn device(&mut self, name: &str, mem_mb: u64) -> WorkerConfig {
        device_cfg(&self.url.clone(), &mut self.dirs, name, mem_mb)
    }

    pub async fn start(&mut self, cfg: WorkerConfig) -> WorkerHandle {
        let id = cfg.device_id.clone().unwrap();
        let h = mito_worker::spawn(cfg);
        let c = self.c.clone();
        wait("device online", 15, || c.device(&id).is_some_and(|d| d.online)).await;
        h
    }

    pub async fn finished(&self, id: &str, secs: u64) -> Job {
        let c = self.c.clone();
        wait(&format!("job {id} to finish"), secs, || c.job(id).is_some_and(|j| j.state.is_terminal())).await;
        self.c.job(id).unwrap()
    }

    pub async fn state(&self, id: &str, state: JobState, secs: u64) -> Job {
        let c = self.c.clone();
        wait(&format!("job {id} to be {state:?}"), secs, || c.job(id).is_some_and(|j| j.state == state)).await;
        self.c.job(id).unwrap()
    }

    pub fn chunks(&self, id: &str) -> Vec<LogChunk> {
        self.c.logs(id, None, 100_000).unwrap()
    }

    pub fn output(&self, id: &str) -> String {
        self.chunks(id).into_iter().filter(|c| c.stream != Stream::System).map(|c| c.data).collect()
    }
}

pub async fn wait(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A job that prints `tick N` every `tick_ms` for `secs` seconds, then `done`.
pub fn ticker(secs: u64, tick_ms: u64) -> JobSpec {
    let mut s = JobSpec::new(JobKind::Command {
        program: STRESS.into(),
        args: ["stress", "--mb", "1", "--secs"].map(String::from).into_iter().chain([secs.to_string(), "--tick-ms".into(), tick_ms.to_string()]).collect(),
    });
    s.resources.mem_mb = 100;
    s
}

pub fn stress(mb: u64, secs: u64, reserve_mb: u64) -> JobSpec {
    let mut s = JobSpec::new(JobKind::Command {
        program: STRESS.into(),
        args: vec!["stress".into(), "--mb".into(), mb.to_string(), "--secs".into(), secs.to_string()],
    });
    s.resources.mem_mb = reserve_mb;
    s
}

/// The `tick N` numbers found in a job's stdout, in stored order.
pub fn tick_numbers(chunks: &[LogChunk]) -> Vec<u64> {
    let text: String = chunks.iter().filter(|c| c.stream == Stream::Stdout).map(|c| c.data.as_str()).collect();
    text.lines().filter_map(|l| l.trim().strip_prefix("tick ")).filter_map(|n| n.trim().parse().ok()).collect()
}

/// Log sequence numbers must be strictly increasing and gap-free from 0.
pub fn assert_seq_contiguous(chunks: &[LogChunk]) {
    for (i, c) in chunks.iter().enumerate() {
        assert_eq!(c.seq, i as u64, "log seq gap or repeat at index {i}: {:?}", chunks.iter().map(|c| c.seq).collect::<Vec<_>>());
    }
}

/// Ticks must be exactly 1..=n, once each, in order (no loss, no duplicates).
pub fn assert_ticks_exact(chunks: &[LogChunk]) {
    let ticks = tick_numbers(chunks);
    assert!(!ticks.is_empty(), "no ticks at all");
    let want: Vec<u64> = (1..=ticks.len() as u64).collect();
    assert_eq!(ticks, want, "tick output was lost, duplicated or reordered");
}

// ----- a minimal HTTP client ---------------------------------------------------

pub struct Resp {
    pub status: u16,
    pub body: String,
}

impl Resp {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// One request over a fresh connection. A dropped connection (a panicking
/// handler) shows up as status 0.
pub async fn http(url: &str, method: &str, path: &str, token: Option<&str>, body: Option<&[u8]>) -> Resp {
    let addr = url.trim_start_matches("http://");
    let Ok(mut s) = tokio::net::TcpStream::connect(addr).await else { return Resp { status: 0, body: String::new() } };
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    let mut bytes = req.into_bytes();
    if let Some(b) = body {
        bytes.extend_from_slice(b);
    }
    // The server may answer (e.g. 413) and close before reading everything.
    let _ = s.write_all(&bytes).await;
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw).to_string();
    let status = text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    if text.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = dechunk(&body);
    }
    Resp { status, body }
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((len, tail)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(len.trim(), 16).unwrap_or(0);
        if n == 0 || tail.len() < n {
            break;
        }
        out.push_str(&tail[..n]);
        rest = tail[n..].trim_start_matches("\r\n");
    }
    out
}

// ----- a hand-driven worker over a raw WebSocket ---------------------------------

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use mito_proto::{BackendKind, CoordMsg, DeviceInfo, PROTOCOL_VERSION, Platform, Resources, WorkerMsg};

pub struct RawDev {
    pub ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub device_id: String,
}

pub fn raw_info(device_id: &str, max_jobs: u32) -> DeviceInfo {
    DeviceInfo {
        device_id: device_id.into(),
        name: device_id.into(),
        platform: Platform::Linux,
        os_version: "test".into(),
        arch: "x86_64".into(),
        hostname: device_id.into(),
        backends: vec![BackendKind::Process],
        agents: vec![],
        tags: vec![],
        max_concurrent_jobs: max_jobs,
        reserve_mb: 0,
        worker_version: "chaos".into(),
        remote_share: true,
        can_standby: false,
        toolchains: vec![],
        workspaces: false,
    }
}

pub fn raw_resources(mem_mb: u64) -> Resources {
    Resources {
        cpu_cores: 4,
        cpu_usage: 1.0,
        mem_total_mb: mem_mb,
        mem_available_mb: mem_mb,
        accepting: true,
        ..Default::default()
    }
}

impl RawDev {
    /// Connect and say hello; waits for the coordinator's answer.
    pub async fn join(url: &str, token: &str, device_id: &str, mem_mb: u64, running: Vec<String>) -> Result<RawDev, String> {
        let mut d = RawDev::connect(url).await;
        d.device_id = device_id.to_string();
        d.send(&WorkerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            token: token.into(),
            device: raw_info(device_id, 4),
            resources: raw_resources(mem_mb),
            running_jobs: running,
            paused_jobs: vec![],
        })
        .await;
        match d.recv(10_000).await {
            Some(CoordMsg::Welcome { .. }) => Ok(d),
            Some(CoordMsg::Refused { reason }) => Err(reason),
            other => Err(format!("unexpected answer to hello: {other:?}")),
        }
    }

    pub async fn connect(url: &str) -> RawDev {
        let ws_url = format!("ws://{}/ws/worker", url.trim_start_matches("http://"));
        let (ws, _) = tokio_tungstenite::connect_async(ws_url).await.expect("ws connect");
        RawDev { ws, device_id: String::new() }
    }

    pub async fn send(&mut self, m: &WorkerMsg) {
        let _ = self.ws.send(Message::Text(serde_json::to_string(m).unwrap().into())).await;
    }

    pub async fn send_raw(&mut self, text: &str) {
        let _ = self.ws.send(Message::Text(text.to_string().into())).await;
    }

    /// Next coordinator message, or `None` on close / timeout.
    pub async fn recv(&mut self, timeout_ms: u64) -> Option<CoordMsg> {
        loop {
            match tokio::time::timeout(Duration::from_millis(timeout_ms), self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(&t).ok(),
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => return None,
                Ok(Some(Ok(_))) => continue,
            }
        }
    }

    /// Wait for a `StartJob`; returns its job id and attempt.
    pub async fn next_start(&mut self, timeout_ms: u64) -> Option<(String, u32)> {
        let end = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < end {
            if let Some(CoordMsg::StartJob { job_id, attempt, .. }) = self.recv(500).await {
                return Some((job_id, attempt));
            }
        }
        None
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

pub fn exited(reason: mito_proto::ExitReason, code: Option<i32>) -> mito_proto::JobOutcome {
    mito_proto::JobOutcome { reason, exit_code: code, peak_mem_mb: Some(1), duration_ms: 10 }
}

pub fn chunk(seq: u64, data: &str) -> LogChunk {
    LogChunk { seq, stream: Stream::Stdout, data: data.into(), ts_ms: mito_proto::now_ms() }
}

// ----- a coordinator that can be killed -----------------------------------------

/// A coordinator that can be stopped and started again on the same port, like
/// a process that crashed and was restarted. `serve_until` runs it on a private
/// runtime and thread, so `kill` must signal it and wait for that to end.
pub struct CoordProc {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    served: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
    pub c: Arc<Coordinator>,
    pub url: String,
    pub port: u16,
}

impl CoordProc {
    /// `port == 0` picks a free one; pass the old port to come back where the
    /// workers expect us.
    ///
    /// The port is never an ephemeral one: while this coordinator is down,
    /// another test binding port 0 could be handed it, and our workers would
    /// reconnect to that test's coordinator.
    pub async fn start(config: Config, port: u16) -> CoordProc {
        let c = Coordinator::new(config).unwrap();
        let mut listener = None;
        for i in 0..100u32 {
            // Below the ephemeral ranges of Linux (32768+) and Windows (49152+).
            let p = if port != 0 { port } else { 21_000 + ((std::process::id().wrapping_mul(7919) + i * 97) % 8_000) as u16 };
            match tokio::net::TcpListener::bind(("127.0.0.1", p)).await {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        let listener = listener.expect("could not bind the coordinator port");
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(mito_coordinator::serve_until(c.clone(), listener, async {
            let _ = stopped.await;
        }));
        CoordProc { stop: Some(stop), served: Some(served), c, url: format!("http://127.0.0.1:{port}"), port }
    }

    /// Pull the plug: returns once its listener, connections and scheduler are gone.
    pub async fn kill(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(served) = self.served.take() {
            let _ = served.await;
        }
    }
}
