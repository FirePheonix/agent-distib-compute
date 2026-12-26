//! A small typed client for the coordinator API.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use mito_proto::{ClusterSummary, DeviceView, Event, Job, JobSpec, LogChunk};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Profile {
    pub url: String,
    pub token: String,
    /// Where else the coordinator can be reached (its standby), as
    /// `/api/cluster` last said: tried when `url` doesn't answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<String>,
}

/// What a cell's private file (`mito … --cell <file>`) holds: the job's own
/// access, written by the worker that runs it.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct CellProfile {
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub job_id: Option<String>,
    /// Where else the coordinator can be reached.
    #[serde(default)]
    pub fallbacks: Vec<String>,
}

static CELL: std::sync::OnceLock<CellProfile> = std::sync::OnceLock::new();

/// Use a cell's file for this process (from `--cell`).
pub fn set_cell(path: &std::path::Path) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let cell: CellProfile = serde_json::from_str(&text).with_context(|| format!("{} is not a cell file", path.display()))?;
    let _ = CELL.set(cell);
    Ok(())
}

/// The cell this process runs as, if `--cell` was given.
pub fn cell() -> Option<&'static CellProfile> {
    CELL.get()
}

pub fn profile_path() -> PathBuf {
    mito_proto::home_dir().join("cli.json")
}

/// Save `fallbacks` in the profile at `path`, if that profile is for the
/// coordinator at `main` and they changed. Returns whether it wrote.
pub fn save_fallbacks(path: &std::path::Path, main: &str, fallbacks: &[String]) -> Result<bool> {
    let Some(mut p) = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Profile>(&s).ok()) else {
        return Ok(false);
    };
    if normalize_url(&p.url) != normalize_url(main) || p.fallbacks == fallbacks {
        return Ok(false);
    }
    p.fallbacks = fallbacks.to_vec();
    std::fs::write(path, serde_json::to_string_pretty(&p)?)?;
    Ok(true)
}

impl Profile {
    /// Saved profile, overridden by MITO_URL / MITO_TOKEN.
    pub fn load() -> Result<Profile> {
        let mut p: Profile = std::fs::read_to_string(profile_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Ok(u) = std::env::var("MITO_URL") {
            p.url = u;
        }
        if let Ok(t) = std::env::var("MITO_TOKEN") {
            p.token = t;
        }
        if let Some(c) = cell() {
            p.url = c.url.clone();
            p.token = c.token.clone();
            p.fallbacks = c.fallbacks.clone();
        }
        if p.url.is_empty() {
            p.url = format!("http://localhost:{}", mito_proto::DEFAULT_PORT);
        }
        if p.token.is_empty() {
            bail!("not logged in: run `mito login --url http://<coordinator>:7070 --token <token>` or `mito pair`");
        }
        Ok(p)
    }

    pub fn save(&self) -> Result<()> {
        let path = profile_path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }
}

/// A coordinator address as typed (`host`, `host:port`, `[::1]`, `https://host/`)
/// as a base URL. Plain http gets the default port; https keeps 443.
pub fn normalize_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let (scheme, rest) = match u.split_once("://") {
        Some((s, r)) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => (s.to_ascii_lowercase(), r),
        _ => ("http".to_string(), u),
    };
    // Only the authority matters; a path someone pasted is dropped.
    let host = rest.split('/').next().unwrap_or("");
    let has_port = if let Some(after) = host.strip_prefix('[') {
        after.split_once(']').is_some_and(|(_, tail)| tail.starts_with(':'))
    } else {
        host.contains(':')
    };
    // A bare IPv6 address (two or more colons, no brackets) has no port.
    let (host, has_port) = if !host.starts_with('[') && host.matches(':').count() > 1 { (format!("[{host}]"), false) } else { (host.to_string(), has_port) };
    if has_port || scheme == "https" { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{}", mito_proto::DEFAULT_PORT) }
}

/// Percent-encode one URL path segment or query value.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

type EventStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// How many times in a row `follow` reopens a dropped event stream.
const RECONNECTS: u32 = 8;

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(500 * 2u64.pow(attempt.min(5))).min(Duration::from_secs(15))
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    /// The address in use: the profile's, or a fallback once it stopped
    /// answering. Shared by clones, so they all move together.
    current: std::sync::Arc<std::sync::RwLock<String>>,
    /// The profile's address, then its fallbacks.
    candidates: std::sync::Arc<std::sync::RwLock<Vec<String>>>,
    token: String,
}

impl Client {
    pub fn new(p: &Profile) -> Client {
        let main = normalize_url(&p.url);
        let mut candidates = vec![main.clone()];
        for f in &p.fallbacks {
            let f = normalize_url(f);
            if !candidates.contains(&f) {
                candidates.push(f);
            }
        }
        Client {
            http: reqwest::Client::builder().timeout(Duration::from_secs(30)).build().expect("http client"),
            current: std::sync::Arc::new(std::sync::RwLock::new(main)),
            candidates: std::sync::Arc::new(std::sync::RwLock::new(candidates)),
            token: p.token.clone(),
        }
    }

    /// The coordinator's address in use.
    pub fn base(&self) -> String {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Send the request `build` makes for an address. If the address in use
    /// can't be connected to (so the request never left), try the others:
    /// the main one first, then the fallbacks, and stay on the one that
    /// answers.
    async fn send(&self, build: impl Fn(&str) -> reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let first = self.base();
        let err = match build(&first).send().await {
            Ok(r) => return Ok(r),
            Err(e) if !e.is_connect() => return Err(anyhow::Error::from(e).context(format!("cannot reach {first}"))),
            Err(e) => e,
        };
        let others: Vec<String> = self.candidates.read().unwrap_or_else(|e| e.into_inner()).iter().filter(|c| **c != first).cloned().collect();
        for other in others {
            if let Ok(r) = build(&other).send().await {
                eprintln!("mito: {first} isn't answering; using {other}");
                *self.current.write().unwrap_or_else(|e| e.into_inner()) = other;
                return Ok(r);
            }
        }
        Err(anyhow::Error::from(err).context(format!("cannot reach {first}")))
    }

    async fn read<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let mut body = resp.text().await?;
        if !status.is_success() {
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                .unwrap_or(body);
            bail!("{status}: {msg}");
        }
        if body.trim().is_empty() {
            body = "null".into();
        }
        serde_json::from_str(&body).with_context(|| format!("unexpected response: {body}"))
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let r = self.send(|b| self.http.get(format!("{b}{path}")).bearer_auth(&self.token)).await?;
        Self::read(r).await
    }

    /// `get` for a request the server holds open for up to `wait_secs` (a
    /// long poll), so the usual 30 s limit doesn't cut it off.
    pub async fn get_waiting<T: DeserializeOwned>(&self, path: &str, wait_secs: u64) -> Result<T> {
        let r = self.send(|b| self.http.get(format!("{b}{path}")).bearer_auth(&self.token).timeout(Duration::from_secs(wait_secs + 30))).await?;
        Self::read(r).await
    }

    /// The job to continue for `id`: a session id (its first job) means the
    /// session's newest job; any other id is used as given.
    pub async fn continue_target(&self, id: &str) -> String {
        let sessions: Vec<mito_proto::Session> = self.get("/api/sessions?limit=500").await.unwrap_or_default();
        sessions.iter().find(|s| s.id == id).and_then(|s| s.jobs.last().cloned()).unwrap_or_else(|| id.to_string())
    }

    /// Continue a finished agent job; returns the new job.
    pub async fn continue_job(&self, id: &str, prompt: &str, timeout_secs: Option<u64>, allow: &[String]) -> Result<Job> {
        let mut body = serde_json::json!({ "prompt": prompt, "allow": allow });
        if let Some(t) = timeout_secs {
            body["timeout_secs"] = t.into();
        }
        let target = self.continue_target(id).await;
        self.post(&format!("/api/jobs/{}/continue", enc(&target)), &body).await
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let r = self.send(|b| self.http.delete(format!("{b}{path}")).bearer_auth(&self.token)).await?;
        Self::read(r).await
    }

    pub async fn post<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        let r = self.send(|b| self.http.post(format!("{b}{path}")).bearer_auth(&self.token).json(body)).await?;
        Self::read(r).await
    }

    pub async fn put<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        let r = self.send(|b| self.http.put(format!("{b}{path}")).bearer_auth(&self.token).json(body)).await?;
        Self::read(r).await
    }

    /// The network's summary. Its fallback addresses are learnt on the way:
    /// kept for this process, and saved in the profile when it is this
    /// coordinator's (never from inside a cell, whose access isn't saved).
    pub async fn summary(&self) -> Result<ClusterSummary> {
        let s: ClusterSummary = self.get("/api/cluster").await?;
        self.learn_fallbacks(&s.fallbacks);
        Ok(s)
    }

    fn learn_fallbacks(&self, fallbacks: &[String]) {
        let main = {
            let mut c = self.candidates.write().unwrap_or_else(|e| e.into_inner());
            for f in fallbacks.iter().map(|f| normalize_url(f)) {
                if !c.contains(&f) {
                    c.push(f);
                }
            }
            c[0].clone()
        };
        if cell().is_none() && std::env::var_os("MITO_URL").is_none() {
            let _ = save_fallbacks(&profile_path(), &main, fallbacks);
        }
    }

    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        self.get("/api/devices").await
    }

    pub async fn jobs(&self, state: Option<&str>, limit: usize) -> Result<Vec<Job>> {
        let q = state.map(|s| format!("&state={}", enc(s))).unwrap_or_default();
        self.get(&format!("/api/jobs?limit={limit}{q}")).await
    }

    pub async fn job(&self, id: &str) -> Result<Job> {
        self.get(&format!("/api/jobs/{}", enc(id))).await
    }

    pub async fn submit(&self, spec: &JobSpec) -> Result<Job> {
        self.post("/api/jobs", spec).await
    }

    pub async fn cancel(&self, id: &str) -> Result<Job> {
        self.post(&format!("/api/jobs/{}/cancel", enc(id)), &serde_json::json!({})).await
    }

    /// Freeze (`paused`) or resume a running job.
    pub async fn set_paused(&self, id: &str, paused: bool) -> Result<Job> {
        let verb = if paused { "pause" } else { "resume" };
        self.post(&format!("/api/jobs/{}/{verb}", enc(id)), &serde_json::json!({})).await
    }

    /// One page (up to 1,000 chunks) of a job's output after `after`.
    pub async fn logs(&self, id: &str, after: Option<u64>) -> Result<Vec<LogChunk>> {
        let q = after.map(|a| format!("?after={a}")).unwrap_or_default();
        self.get(&format!("/api/jobs/{}/logs{q}", enc(id))).await
    }

    /// Every chunk after `after`, page by page; returns the last seq seen.
    pub async fn logs_from(&self, id: &str, mut after: Option<u64>, mut on_chunk: impl FnMut(&LogChunk)) -> Result<Option<u64>> {
        loop {
            let page = self.logs(id, after).await?;
            let Some(last) = page.last().map(|c| c.seq) else { return Ok(after) };
            if after.is_some_and(|a| last <= a) {
                return Ok(after); // a coordinator that ignores `after`: don't loop forever
            }
            for c in &page {
                on_chunk(c);
            }
            after = Some(last);
        }
    }

    /// Everything the job printed so far, as one string.
    pub async fn output(&self, id: &str) -> Result<String> {
        let mut out = String::new();
        self.logs_from(id, None, |c| out.push_str(&c.data)).await?;
        Ok(out)
    }

    async fn open_events(&self, id: &str) -> Result<EventStream> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let ws_url = format!("{}/api/events?job={}", self.base().replacen("http", "ws", 1), enc(id));
        let mut req = ws_url.as_str().into_client_request()?;
        // In a header, so the token never lands in a URL or a proxy's log.
        req.headers_mut().insert("authorization", format!("Bearer {}", self.token).parse()?);
        let (ws, _) = tokio_tungstenite::connect_async(req).await.context("cannot open the event stream")?;
        Ok(ws)
    }

    /// Stream a job's output to `on_chunk` until it finishes; returns the final
    /// job. Chunks arrive in order and exactly once: a gap in the live stream
    /// (the coordinator dropped events for a slow reader) is filled from the
    /// stored log, and a dropped stream is reopened.
    pub async fn follow(&self, id: &str, mut on_chunk: impl FnMut(&LogChunk)) -> Result<Job> {
        let mut last: Option<u64> = None;
        let mut failures = 0u32;
        loop {
            // Subscribe first, then catch up, so nothing falls in between.
            let mut ws = match self.open_events(id).await {
                Ok(ws) => ws,
                Err(e) if failures < RECONNECTS => {
                    failures += 1;
                    eprintln!("mito: {e:#}; retrying");
                    tokio::time::sleep(backoff(failures)).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            last = self.logs_from(id, last, &mut on_chunk).await?;
            if self.job(id).await?.state.is_terminal() {
                return self.drain_tail(id, last, on_chunk).await;
            }
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
                match msg {
                    Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t)))) => match serde_json::from_str::<Event>(&t) {
                        Ok(Event::Log { chunk, .. }) => {
                            failures = 0;
                            let next = last.map_or(0, |l| l + 1);
                            if chunk.seq == next {
                                last = Some(chunk.seq);
                                on_chunk(&chunk);
                            } else if chunk.seq > next {
                                // Missed some: read them (and this one) from the store.
                                last = self.logs_from(id, last, &mut on_chunk).await?;
                            }
                        }
                        Ok(Event::Job { job }) if job.state.is_terminal() => return self.drain_tail(id, last, on_chunk).await,
                        Ok(_) => {}
                        // {"type":"lagged"}: events were dropped; catch up from the store.
                        Err(_) => last = self.logs_from(id, last, &mut on_chunk).await?,
                    },
                    Ok(Some(Ok(_))) => {}
                    Ok(None) | Ok(Some(Err(_))) => {
                        failures += 1;
                        if failures > RECONNECTS {
                            bail!("event stream closed; follow again with `mito logs -f {id}`");
                        }
                        eprintln!("mito: event stream closed; reconnecting");
                        tokio::time::sleep(backoff(failures)).await;
                        break;
                    }
                    Err(_) => {
                        // Quiet for a while: make sure we did not miss the end.
                        if self.job(id).await?.state.is_terminal() {
                            return self.drain_tail(id, last, on_chunk).await;
                        }
                    }
                }
            }
        }
    }

    async fn drain_tail(&self, id: &str, last: Option<u64>, on_chunk: impl FnMut(&LogChunk)) -> Result<Job> {
        self.logs_from(id, last, on_chunk).await?;
        self.job(id).await
    }

    /// Wait up to `secs` for a job to finish; returns it either way.
    pub async fn wait(&self, id: &str, secs: u64) -> Result<Job> {
        let now = std::time::Instant::now();
        let end = now.checked_add(Duration::from_secs(secs)).unwrap_or(now + Duration::from_secs(86_400));
        loop {
            let job = self.job(id).await?;
            if job.state.is_terminal() || std::time::Instant::now() >= end {
                return Ok(job);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use mito_coordinator::{Config, Coordinator};
    use mito_proto::{DeviceInfo, ExitReason, JobOutcome, Resources, Role, Stream, WorkerMsg};

    #[test]
    fn addresses_become_base_urls() {
        let port = mito_proto::DEFAULT_PORT;
        assert_eq!(normalize_url("10.0.0.5"), format!("http://10.0.0.5:{port}"));
        assert_eq!(normalize_url(" host:8080/ "), "http://host:8080");
        assert_eq!(normalize_url("HTTP://host"), format!("http://host:{port}"));
        assert_eq!(normalize_url("https://mito.example.com"), "https://mito.example.com");
        assert_eq!(normalize_url("https://mito.example.com:8443/api/"), "https://mito.example.com:8443");
        assert_eq!(normalize_url("[::1]"), format!("http://[::1]:{port}"));
        assert_eq!(normalize_url("[::1]:9000"), "http://[::1]:9000");
        assert_eq!(normalize_url("fd7a:115c::1"), format!("http://[fd7a:115c::1]:{port}"));
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(enc("abc-1.2_~"), "abc-1.2_~");
        assert_eq!(enc("my laptop"), "my%20laptop");
        assert_eq!(enc("../x?y#z"), "..%2Fx%3Fy%23z");
        assert_eq!(enc("é"), "%C3%A9");
    }

    const TOKEN: &str = "cli-test-token-0123456789";

    /// A coordinator plus a fake worker that has started `job` and will
    /// report whatever output the test sends through `worker_message`.
    async fn running_job() -> (Arc<Coordinator>, Client, String, u64) {
        let (c, url) = mito_coordinator::spawn_local(Config { admin_token: Some(TOKEN.into()), ..Config::default() }).await.unwrap();
        let (code, _) = c.new_pairing_code(Role::Worker);
        let worker_token = c.pair(&code, "fake").unwrap().token;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let hello = WorkerMsg::Hello {
            protocol: mito_proto::PROTOCOL_VERSION,
            token: worker_token,
            device: DeviceInfo {
                device_id: "fake".into(),
                name: "fake".into(),
                platform: mito_proto::Platform::Other,
                os_version: String::new(),
                arch: String::new(),
                hostname: String::new(),
                backends: vec![mito_proto::BackendKind::Process],
                agents: vec![],
                tags: vec![],
                max_concurrent_jobs: 4,
                reserve_mb: 0,
                worker_version: String::new(),
                remote_share: true,
                can_standby: false,
                toolchains: vec![],
                workspaces: false,
            },
            resources: Resources { cpu_cores: 4, mem_total_mb: 8000, mem_available_mb: 8000, accepting: true, ..Resources::default() },
            running_jobs: vec![],
            paused_jobs: vec![],
        };
        let (_, conn) = c.worker_connected(hello, tx).unwrap();
        let job = c.submit(JobSpec::shell("echo")).unwrap();
        // Wait for the scheduler to hand it to the fake worker.
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(m) = rx.recv().await {
                if matches!(m, mito_proto::CoordMsg::StartJob { .. }) {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("job was never placed: {:?}", c.job(&job.id).map(|j| j.pending_reason)));
        std::mem::forget(rx); // keep the channel open, like a live connection
        c.worker_message("fake", conn, WorkerMsg::JobStarted { job_id: job.id.clone(), pid: None });
        let client = Client::new(&Profile { url, token: TOKEN.into(), ..Default::default() });
        (c, client, job.id, conn)
    }

    fn out(c: &Coordinator, conn: u64, id: &str, data: String) {
        let chunk = LogChunk { seq: 0, stream: Stream::Stdout, data, ts_ms: 0 };
        c.worker_message("fake", conn, WorkerMsg::JobOutput { job_id: id.into(), chunk });
    }

    fn exit(c: &Coordinator, conn: u64, id: &str) {
        let outcome = JobOutcome { reason: ExitReason::Exited, exit_code: Some(0), peak_mem_mb: None, duration_ms: 1 };
        c.worker_message("fake", conn, WorkerMsg::JobExited { job_id: id.into(), outcome });
    }

    #[test]
    fn fallbacks_are_saved_only_for_the_same_coordinator() {
        let dir = std::env::temp_dir().join(format!("mito-cli-fallbacks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cli.json");
        let fb = vec!["10.0.0.9:7070".to_string()];
        assert!(!save_fallbacks(&path, "http://laptop:7070", &fb).unwrap(), "no profile, nothing to update");
        std::fs::write(&path, r#"{"url":"laptop","token":"secret"}"#).unwrap();
        assert!(!save_fallbacks(&path, "http://elsewhere:7070", &fb).unwrap(), "another coordinator's");
        assert!(save_fallbacks(&path, "http://laptop:7070", &fb).unwrap());
        assert!(!save_fallbacks(&path, "laptop", &fb).unwrap(), "unchanged");
        let p: Profile = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((p.url.as_str(), p.token.as_str(), p.fallbacks), ("laptop", "secret", fb));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moves_to_the_standby_when_the_main_address_is_gone() {
        let (_c, url) = mito_coordinator::spawn_local(Config { admin_token: Some(TOKEN.into()), ..Config::default() }).await.unwrap();
        let dead = format!("http://127.0.0.1:{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        let client = Client::new(&Profile { url: dead.clone(), token: TOKEN.into(), fallbacks: vec![url.clone()] });
        let copy = client.clone();
        assert!(client.summary().await.is_ok());
        assert_eq!(copy.base(), url, "every clone moved");
        // Without fallbacks it fails, naming the address.
        let alone = Client::new(&Profile { url: dead.clone(), token: TOKEN.into(), ..Default::default() });
        assert!(format!("{:#}", alone.summary().await.unwrap_err()).contains(&dead));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_every_page_of_a_long_log() {
        let (c, client, id, conn) = running_job().await;
        for i in 0..2500 {
            out(&c, conn, &id, format!("{i}\n"));
        }
        exit(&c, conn, &id);
        let mut seen = Vec::new();
        client.logs_from(&id, None, |ch| seen.push(ch.data.trim().parse::<u32>().unwrap())).await.unwrap();
        assert_eq!(seen, (0..2500).collect::<Vec<_>>());
        assert_eq!(client.output(&id).await.unwrap().lines().count(), 2500);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follow_prints_every_chunk_once_in_order() {
        let (c, client, id, conn) = running_job().await;
        // Some output before following, more than one page of it.
        for i in 0..1500 {
            out(&c, conn, &id, format!("{i}\n"));
        }
        let writer = {
            let (c, id) = (c.clone(), id.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                for i in 1500..4000 {
                    out(&c, conn, &id, format!("{i}\n"));
                    if i % 500 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
                exit(&c, conn, &id);
            })
        };
        let mut seen = Vec::new();
        let job = tokio::time::timeout(Duration::from_secs(30), client.follow(&id, |ch| seen.push(ch.data.trim().parse::<u32>().unwrap())))
            .await
            .expect("follow never ended")
            .unwrap();
        writer.await.unwrap();
        assert!(job.state.is_terminal());
        assert_eq!(seen, (0..4000).collect::<Vec<_>>());
    }
}
