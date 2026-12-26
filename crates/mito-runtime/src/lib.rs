//! What the app runs: an in-process worker, and in host mode the
//! coordinator, plus the settings that survive restarts.

pub mod standby;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{info, warn};
use mito_proto::{DEFAULT_PORT, PairRequest, PairResponse, Role};
use mito_worker::telemetry::{Probe, Simulation};
use mito_worker::{Control, Settings, Sharing, Status, WorkerConfig, WorkerHandle};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// This computer runs the coordinator (and shares itself).
    Host,
    /// This computer joined another coordinator.
    Join,
}

/// Saved in `app.json` in the app's data directory.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
struct Saved {
    mode: Option<Mode>,
    /// The coordinator's base URL, e.g. `http://192.168.1.20:7070`.
    url: Option<String>,
    /// Token for the API (admin when hosting, usually client when joined).
    token: Option<String>,
    role: Option<Role>,
    /// Token the embedded worker joins with.
    worker_token: Option<String>,
    name: Option<String>,
    #[serde(default)]
    sharing: Sharing,
    /// Port the hosted coordinator listens on.
    port: Option<u16>,
}

/// This computer's size, for the sharing sliders.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Machine {
    pub hostname: String,
    pub platform: String,
    pub cpu_cores: u32,
    pub mem_total_mb: u64,
    pub disk_total_mb: u64,
}

/// Everything the window shows about this app.
#[derive(Serialize, Clone, Debug)]
pub struct Snapshot {
    pub mode: Option<Mode>,
    /// URL the app uses for the API.
    pub url: Option<String>,
    /// When hosting: the address other devices use.
    pub lan_address: Option<String>,
    pub can_control: bool,
    pub is_admin: bool,
    pub name: String,
    /// The embedded worker; `None` when this computer does not share.
    pub worker: Option<Status>,
    pub sharing: Sharing,
    pub machine: Machine,
    pub error: Option<String>,
    /// Non-fatal notice, e.g. the saved port was busy so this session uses another.
    pub warning: Option<String>,
    pub version: &'static str,
}

struct Hosted {
    port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    server: JoinHandle<()>,
    beacon: JoinHandle<()>,
}

/// The standby loop, when this computer joined a network.
struct StandbyTask {
    stop: tokio::sync::watch::Sender<bool>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    worker: Option<WorkerHandle>,
    hosted: Option<Hosted>,
    standby: Option<StandbyTask>,
    error: Option<String>,
    warning: Option<String>,
}

pub struct Runtime {
    dir: PathBuf,
    http: reqwest::Client,
    machine: Machine,
    inner: Mutex<Inner>,
    /// Serialises host/join/leave/shutdown so a slow stop never holds `inner`.
    lifecycle: Mutex<()>,
    /// The coordinator address that last answered `api`, when it isn't the
    /// saved one (the standby, while the main machine is away).
    api_base: std::sync::Mutex<Option<String>>,
}

/// Where to send the app's API calls, in order: the address that answered
/// last, then the saved one, then the standby's (as `host:port`, saved by the
/// worker), so the app follows a takeover and comes back after it.
fn api_bases(last: Option<String>, url: &str, fallbacks: &[String]) -> Vec<String> {
    let mut v: Vec<String> = last.into_iter().collect();
    for b in std::iter::once(url.to_string()).chain(fallbacks.iter().map(|a| format!("http://{a}"))) {
        if !v.contains(&b) {
            v.push(b);
        }
    }
    v
}

impl Runtime {
    pub fn new(dir: PathBuf) -> Runtime {
        let _ = std::fs::create_dir_all(&dir);
        let saved = load_saved(&dir);
        let worker_dir = dir.join("worker");
        let mut probe = Probe::new(&worker_dir, Simulation::default());
        let r = probe.resources(0, &WorkerConfig::new(worker_dir.clone()).policy);
        let machine = Machine {
            hostname: mito_worker::hostname(),
            platform: probe.platform().as_str().to_string(),
            cpu_cores: r.cpu_cores,
            mem_total_mb: r.mem_total_mb,
            disk_total_mb: r.disk_total_mb,
        };
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(3)).build().expect("http client");
        Runtime { dir, http, machine, inner: Mutex::new(Inner { saved, ..Default::default() }), lifecycle: Mutex::new(()), api_base: Default::default() }
    }

    /// Start whatever was running last time. Returns whether sharing is paused.
    pub async fn resume(self: &Arc<Self>) -> bool {
        let _op = self.lifecycle.lock().await;
        let mut g = self.inner.lock().await;
        if g.saved.mode.is_some()
            && let Err(e) = self.start(&mut g).await
        {
            warn!(error = %e, "could not start");
            g.error = Some(e.to_string());
        }
        // Starting may have filled in the port and tokens.
        self.save(&g.saved);
        g.saved.sharing.paused
    }

    pub async fn snapshot(&self) -> Snapshot {
        let g = self.inner.lock().await;
        let s = &g.saved;
        Snapshot {
            mode: s.mode,
            url: s.url.clone(),
            lan_address: g.hosted.as_ref().map(|h| format!("{}:{}", lan_ip().unwrap_or_else(|| "localhost".into()), h.port)),
            can_control: s.token.is_some() && s.role.is_some_and(|r| r.can_use_api()),
            is_admin: s.role == Some(Role::Admin),
            name: s.name.clone().unwrap_or_else(|| self.machine.hostname.clone()),
            worker: g.worker.as_ref().map(|w| w.status.borrow().clone()),
            sharing: s.sharing.clone(),
            machine: self.machine.clone(),
            error: g.error.clone(),
            warning: g.warning.clone(),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    /// Make this computer the network's coordinator.
    pub async fn host(&self, name: Option<String>) -> Result<()> {
        let _op = self.lifecycle.lock().await;
        self.stop_all().await;
        let mut g = self.inner.lock().await;
        let sharing = g.saved.sharing.clone();
        let port = g.saved.port;
        g.saved = Saved { mode: Some(Mode::Host), name: clean(name), sharing, port, ..Default::default() };
        g.error = None;
        g.warning = None;
        let r = self.start(&mut g).await;
        self.save(&g.saved);
        r
    }

    /// Join another coordinator with a one-time code.
    pub async fn join(&self, address: &str, code: &str, name: Option<String>) -> Result<()> {
        let url = match address.trim() {
            "" => match mito_worker::net::discover(Duration::from_secs(4)).await? {
                Some(a) => format!("http://{a}"),
                None => bail!("no Mitochondria network found on this Wi-Fi; type its address"),
            },
            a => normalize_url(a)?,
        };
        let name = clean(name);
        let client_name = format!("{} (Mitochondria app)", name.clone().unwrap_or_else(mito_worker::hostname));
        let resp = self
            .http
            .post(format!("{url}/api/pair"))
            .json(&PairRequest { code: code.chars().filter(|c| !c.is_whitespace()).collect(), client_name: Some(client_name) })
            .send()
            .await
            .with_context(|| format!("could not reach {url}"))?;
        if !resp.status().is_success() {
            let body: Value = resp.json().await.unwrap_or_default();
            bail!("{}", body["error"].as_str().unwrap_or("the code was refused"));
        }
        let p: PairResponse = resp.json().await?;
        let (token, worker_token) = match p.role {
            Role::Worker => (None, Some(p.token)),
            Role::Admin => (Some(p.token.clone()), Some(p.token)),
            Role::Client => (Some(p.token), p.worker_token),
        };

        let _op = self.lifecycle.lock().await;
        self.stop_all().await;
        let mut g = self.inner.lock().await;
        let sharing = g.saved.sharing.clone();
        g.warning = None;
        g.saved = Saved {
            mode: Some(Mode::Join),
            url: Some(url),
            role: Some(p.role),
            token,
            worker_token,
            name,
            sharing,
            port: None,
        };
        g.error = None;
        let r = self.start(&mut g).await;
        self.save(&g.saved);
        r
    }

    /// Stop sharing and forget the network.
    pub async fn leave(&self) -> Result<()> {
        let _op = self.lifecycle.lock().await;
        self.stop_all().await;
        let mut g = self.inner.lock().await;
        let sharing = g.saved.sharing.clone();
        g.saved = Saved { sharing, ..Default::default() };
        g.error = None;
        g.warning = None;
        self.save(&g.saved);
        Ok(())
    }

    pub async fn set_sharing(&self, sharing: Sharing) -> Result<()> {
        let mut g = self.inner.lock().await;
        g.saved.sharing = sharing.clone();
        self.save(&g.saved);
        if let Some(w) = &g.worker {
            let _ = w.ctl.send(Control::Reconfigure(Settings { sharing: Some(sharing), ..Default::default() }));
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        let _op = self.lifecycle.lock().await;
        self.stop_all().await;
    }

    /// Forward a call to the coordinator's API with this app's token.
    pub async fn api(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let (url, token) = {
            let g = self.inner.lock().await;
            match (&g.saved.url, &g.saved.token) {
                (Some(u), Some(t)) => (u.clone(), t.clone()),
                _ => bail!("not connected to a Mitochondria network"),
            }
        };
        let m = validate_api_call(method, path)?;
        let last = self.api_base.lock().ok().and_then(|g| g.clone());
        let bases = api_bases(last, &url, &mito_worker::load_fallbacks(&self.dir.join("worker")));
        let mut resp = None;
        let mut err = None;
        for base in &bases {
            let mut req = self.http.request(m.clone(), format!("{base}{path}")).bearer_auth(&token);
            if let Some(b) = &body {
                req = req.json(b);
            }
            // Cleaning waits for the device (the coordinator allows it 30 s).
            if path.ends_with("/clean") {
                req = req.timeout(Duration::from_secs(40));
            }
            match req.send().await {
                Ok(r) => {
                    if let Ok(mut g) = self.api_base.lock() {
                        *g = (*base != url).then(|| base.clone());
                    }
                    resp = Some(r);
                    break;
                }
                // Only an address that can't be reached is worth trying past.
                Err(e) if e.is_connect() => err = Some(e),
                Err(e) => return Err(e).with_context(|| format!("could not reach {base}")),
            }
        }
        let Some(resp) = resp else {
            return Err(err.map(anyhow::Error::from).unwrap_or_else(|| anyhow::anyhow!("no address to try"))).with_context(|| format!("could not reach {url}"));
        };
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let value: Value = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
        if !status.is_success() {
            bail!("{}", value["error"].as_str().map(str::to_string).unwrap_or_else(|| format!("{status}")));
        }
        Ok(value)
    }

    // ----- internals --------------------------------------------------------

    async fn start(&self, g: &mut Inner) -> Result<()> {
        match g.saved.mode {
            Some(Mode::Host) => {
                let hosted = self.start_coordinator(g).await?;
                let addr = format!("127.0.0.1:{}", hosted.port);
                g.hosted = Some(hosted);
                let token = g.saved.token.clone().context("no admin token")?;
                g.worker = Some(self.start_worker(&g.saved, addr, token));
            }
            Some(Mode::Join) => {
                if let (Some(url), Some(token)) = (g.saved.url.clone(), g.saved.worker_token.clone()) {
                    let worker = self.start_worker(&g.saved, url.clone(), token);
                    g.standby = Some(self.start_standby(url, worker.status.clone()));
                    g.worker = Some(worker);
                }
            }
            None => {}
        }
        Ok(())
    }

    async fn start_coordinator(&self, g: &mut Inner) -> Result<Hosted> {
        let config = mito_coordinator::Config {
            db_path: Some(self.dir.join("coordinator").join("mito.db")),
            ..Default::default()
        };
        let c = mito_coordinator::Coordinator::new(config.clone())?;
        let want = g.saved.port.unwrap_or(DEFAULT_PORT);
        let mut listener = None;
        for attempt in 0..10 {
            match tokio::net::TcpListener::bind(("0.0.0.0", want)).await {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                Err(e) => {
                    if attempt == 9 {
                        warn!(port = want, error = %e, "port busy");
                    } else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
        let (listener, persist_port) = match listener {
            Some(l) => (l, true),
            None => {
                g.warning = Some(format!(
                    "Port {want} is in use, so this session uses another port. Other devices set up for {want} will not find this computer until it is free."
                ));
                (tokio::net::TcpListener::bind(("0.0.0.0", 0)).await?, false)
            }
        };
        let port = listener.local_addr()?.port();
        if persist_port {
            g.saved.port = Some(port);
        }
        g.saved.url = Some(format!("http://127.0.0.1:{port}"));
        g.saved.token = Some(c.admin_token().to_string());
        g.saved.role = Some(Role::Admin);
        g.saved.worker_token = g.saved.token.clone();
        let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
        // Serves until stopped, and takes control back if the standby took over.
        let server = tokio::spawn(standby::run_host(c, config, listener, stop_rx, self.http.clone(), standby::Timings::default()));
        let name = g.saved.name.clone().unwrap_or_else(|| self.machine.hostname.clone());
        let beacon = tokio::spawn(mito_coordinator::discovery::announce(port, name));
        info!(port, "hosting a Mitochondria network");
        Ok(Hosted { port, stop: Some(stop), server, beacon })
    }

    fn start_worker(&self, saved: &Saved, coordinator: String, token: String) -> WorkerHandle {
        let mut cfg = WorkerConfig::new(self.dir.join("worker"));
        cfg.coordinator = Some(coordinator);
        cfg.token = Some(token);
        cfg.name = saved.name.clone();
        cfg.sharing = saved.sharing.clone();
        // The app can keep a copy of the coordinator and take over.
        cfg.can_standby = true;
        mito_worker::spawn(cfg)
    }

    /// Keep a copy of the coordinator at `main` while this device is its
    /// standby, and take over if it goes away.
    fn start_standby(&self, main: String, status: tokio::sync::watch::Receiver<Status>) -> StandbyTask {
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let port = DEFAULT_PORT;
        let addr = format!("{}:{port}", lan_ip().unwrap_or_else(|| self.machine.hostname.clone()));
        let task = tokio::spawn(standby::run_standby(self.http.clone(), main, status, self.dir.join("standby"), port, addr, stop_rx, standby::Timings::default()));
        StandbyTask { stop, task }
    }

    /// Stop the worker and coordinator. Takes them out under the lock, then
    /// waits without holding it so `snapshot` keeps answering.
    async fn stop_all(&self) {
        let (worker, hosted, standby) = {
            let mut g = self.inner.lock().await;
            (g.worker.take(), g.hosted.take(), g.standby.take())
        };
        if let Some(s) = standby {
            let _ = s.stop.send(true);
            if tokio::time::timeout(Duration::from_secs(10), s.task).await.is_err() {
                warn!("the standby did not stop in time");
            }
        }
        if let Some(w) = worker {
            let _ = w.ctl.send(Control::Shutdown);
            let _ = tokio::time::timeout(Duration::from_secs(10), w.task).await;
        }
        if let Some(mut h) = hosted {
            h.beacon.abort();
            if let Some(stop) = h.stop.take() {
                let _ = stop.send(());
            }
            if tokio::time::timeout(Duration::from_secs(10), &mut h.server).await.is_err() {
                warn!("coordinator did not stop in time");
                h.server.abort();
            }
        }
    }

    fn save(&self, s: &Saved) {
        let path = self.dir.join("app.json");
        if let Err(e) = write_private(&path, &serde_json::to_string_pretty(s).unwrap_or_default()) {
            warn!(error = %e, "could not save settings");
        }
    }
}

/// Write `text` to `path` through a temp file in the same directory and a
/// rename, so a crash never leaves half a file. Created 0600 on Unix.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Read `app.json`. A file that does not parse is moved aside (not lost) and
/// defaults are used.
fn load_saved(dir: &Path) -> Saved {
    let path = dir.join("app.json");
    let Ok(text) = std::fs::read_to_string(&path) else { return Saved::default() };
    match serde_json::from_str::<Saved>(&text) {
        Ok(s) => s,
        Err(e) => {
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let bad = dir.join(corrupt_name(ts));
            match std::fs::rename(&path, &bad) {
                Ok(()) => warn!(error = %e, backup = %bad.display(), "app.json was unreadable; kept a copy and started fresh"),
                Err(re) => warn!(error = %e, rename_error = %re, "app.json was unreadable and could not be set aside"),
            }
            Saved::default()
        }
    }
}

fn corrupt_name(unix_secs: u64) -> String {
    format!("app.json.corrupt-{unix_secs}")
}

/// Only plain `/api/...` paths and ordinary methods may be forwarded.
fn validate_api_call(method: &str, path: &str) -> Result<reqwest::Method> {
    if !path.starts_with("/api/") {
        bail!("only /api/ paths");
    }
    if path.contains("..") || path.contains("//") || path.contains('\\') || path.contains('#') || path.chars().any(|c| c.is_control()) {
        bail!("that path is not allowed");
    }
    let m = method.trim().to_uppercase();
    match m.as_str() {
        "GET" | "POST" | "DELETE" | "PATCH" | "PUT" => Ok(reqwest::Method::from_bytes(m.as_bytes())?),
        _ => bail!("method not allowed"),
    }
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// `192.168.1.5`, `192.168.1.5:7070`, `ws://host:7070/ws/worker` and so on,
/// as `http://host:port`.
fn normalize_url(a: &str) -> Result<String> {
    let a = a.trim().trim_end_matches('/');
    let (scheme, rest) = match a.split_once("://") {
        Some(("https", r)) | Some(("wss", r)) => ("https", r),
        Some((_, r)) => ("http", r),
        None => ("http", a),
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        bail!("type the address of the computer running Mitochondria");
    }
    let has_port = host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    Ok(if has_port { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{DEFAULT_PORT}") })
}

/// This computer's address on the local network (no packets are sent).
fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn joins_with_a_laptop_code_as_controller_and_worker() {
        let (c, url) = mito_coordinator::spawn_local(mito_coordinator::Config::default()).await.unwrap();
        let (code, _) = c.new_pairing_code_with(Role::Client, true);
        let dir = std::env::temp_dir().join(format!("mito-desktop-test-{}", mito_proto::new_id()));
        let rt = Runtime::new(dir.clone());

        rt.join(&url, &code, Some("test-laptop".into())).await.unwrap();
        let snap = rt.snapshot().await;
        assert_eq!(snap.mode, Some(Mode::Join));
        assert!(snap.can_control && !snap.is_admin);

        // The UI token can read the API; the worker joins with its own token.
        let devices = rt.api("GET", "/api/devices", None).await.unwrap();
        assert!(devices.is_array());
        for _ in 0..50 {
            if rt.snapshot().await.worker.is_some_and(|w| w.state == "connected") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(rt.snapshot().await.worker.unwrap().state, "connected");
        assert!(rt.api("POST", "/api/pair/code", None).await.unwrap_err().to_string().contains("admin"));

        // Settings survive a restart; leaving forgets the network.
        let again = Arc::new(Runtime::new(dir.clone()));
        assert_eq!(again.snapshot().await.mode, Some(Mode::Join));
        rt.leave().await.unwrap();
        assert_eq!(rt.snapshot().await.mode, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn api_calls_are_validated() {
        assert!(validate_api_call("get", "/api/jobs?state=running&limit=5").is_ok());
        assert!(validate_api_call("DELETE", "/api/devices/abc").is_ok());
        for bad in ["/x", "/api/../x", "/api/a//b", "/api\\x", "/api/a#b", "/api/a\nb"] {
            assert!(validate_api_call("GET", bad).is_err(), "{bad}");
        }
        assert!(validate_api_call("TRACE", "/api/jobs").is_err());
        assert!(validate_api_call("CONNECT", "/api/jobs").is_err());
    }

    #[test]
    fn corrupt_settings_are_kept() {
        assert_eq!(corrupt_name(42), "app.json.corrupt-42");
        let dir = std::env::temp_dir().join(format!("mito-desktop-corrupt-{}", mito_proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), "{ not json").unwrap();
        let s = load_saved(&dir);
        assert!(s.mode.is_none());
        assert!(!dir.join("app.json").exists());
        let kept = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("app.json.corrupt-"));
        assert!(kept);
        write_private(&dir.join("app.json"), "{}").unwrap();
        write_private(&dir.join("app.json"), "{\"port\":1}").unwrap();
        assert_eq!(load_saved(&dir).port, Some(1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn addresses_become_base_urls() {
        assert_eq!(normalize_url("192.168.1.5").unwrap(), "http://192.168.1.5:7070");
        assert_eq!(normalize_url("192.168.1.5:7171").unwrap(), "http://192.168.1.5:7171");
        assert_eq!(normalize_url("ws://box:7070/ws/worker").unwrap(), "http://box:7070");
        assert_eq!(normalize_url("http://box/").unwrap(), "http://box:7070");
        assert!(normalize_url("  ").is_err());
    }

    #[test]
    fn api_calls_try_the_last_answer_then_the_saved_address_then_the_standby() {
        let fb = vec!["10.0.0.9:7070".to_string()];
        assert_eq!(api_bases(None, "http://laptop:7070", &fb), vec!["http://laptop:7070", "http://10.0.0.9:7070"]);
        assert_eq!(api_bases(Some("http://10.0.0.9:7070".into()), "http://laptop:7070", &fb), vec!["http://10.0.0.9:7070", "http://laptop:7070"]);
        assert_eq!(api_bases(None, "http://laptop:7070", &[]), vec!["http://laptop:7070"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_app_follows_the_standby_when_the_main_address_is_gone() {
        let (c, url) = mito_coordinator::spawn_local(mito_coordinator::Config::default()).await.unwrap();
        let (code, _) = c.new_pairing_code_with(Role::Client, true);
        let dir = std::env::temp_dir().join(format!("mito-desktop-test-{}", mito_proto::new_id()));
        let rt = Runtime::new(dir.clone());
        rt.join(&url, &code, Some("test-laptop".into())).await.unwrap();

        // The main address stops answering; the worker knows a fallback.
        rt.inner.lock().await.saved.url = Some("http://127.0.0.1:1".into());
        // The worker makes its folder in the background; it may not be there yet.
        std::fs::create_dir_all(dir.join("worker")).unwrap();
        std::fs::write(dir.join("worker").join("fallbacks"), url.trim_start_matches("http://")).unwrap();
        let devices = rt.api("GET", "/api/devices", None).await.unwrap();
        assert!(devices.is_array());
        assert_eq!(rt.api_base.lock().unwrap().as_deref(), Some(url.as_str()));

        rt.leave().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
