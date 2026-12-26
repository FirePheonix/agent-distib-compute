//! The standby: a device that keeps a fresh copy of this coordinator's
//! database and takes over when the main machine goes away.
//!
//! The coordinator's part is small. It remembers which device is the standby
//! and gives it a token to pull copies with. It serves those copies
//! (`GET /api/replica`) and tells every worker where the standby can be
//! reached. The pulling, the takeover and the hand-back are the desktop
//! app's runtime (`mito-runtime`).

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{info, warn};

use mito_proto::{CoordMsg, DeviceInfo, Role, now_ms};

use super::{Coordinator, Inner, TokenRec, random_token};
use crate::db::hash_token;

/// Names of the tokens standbys pull copies with.
pub const TOKEN_PREFIX: &str = "standby:";
const KEY: &str = "standby";

/// What `kv` keeps about the standby.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct Setting {
    /// Its device id.
    device: Option<String>,
    /// Where it serves from once it has taken over (`host:port`), as it
    /// said when it last pulled a copy.
    addr: Option<String>,
}

/// A copy of the database for a standby.
pub struct Replica {
    /// Pass back as `since` to get `None` while nothing has changed.
    pub version: u64,
    pub bytes: Vec<u8>,
}

impl Coordinator {
    fn load_setting(&self) -> Setting {
        self.db().kv_get(KEY).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
    }

    fn save_setting(&self, s: &Setting) {
        if let Err(e) = self.db().kv_set(KEY, &serde_json::to_string(s).unwrap_or_default()) {
            warn!(error = %e, "could not save the standby");
        }
    }

    /// The standby's device id and the address it takes over at.
    pub fn standby_setting(&self) -> (Option<String>, Option<String>) {
        let s = self.load_setting();
        (s.device, s.addr)
    }

    /// Addresses to try when this coordinator stops answering, in order.
    pub fn fallbacks(&self) -> Vec<String> {
        let s = self.load_setting();
        match (s.device, s.addr) {
            (Some(_), Some(addr)) => vec![addr],
            _ => vec![],
        }
    }

    /// Choose the standby (`None`: no standby). Takes a device id or name.
    /// Returns the chosen device's id.
    pub fn set_standby(&self, device: Option<&str>) -> Result<Option<String>> {
        if self.config.serving_as_standby {
            bail!("this is the standby, serving while the main machine is away; choose a standby there");
        }
        let mut inner = self.lock();
        let chosen = match device {
            None => None,
            Some(d) => {
                let e = inner
                    .devices
                    .values()
                    .find(|e| e.info.device_id == d || e.info.name.eq_ignore_ascii_case(d))
                    .ok_or_else(|| anyhow!("no device {d}"))?;
                if !e.info.can_standby {
                    bail!("{} can't be the standby: it needs the Mitochondria desktop app running", e.info.name);
                }
                Some(e.info.device_id.clone())
            }
        };
        let old = self.load_setting();
        if old.device == chosen {
            return Ok(chosen);
        }
        // The old standby can no longer pull copies.
        self.revoke_standby_tokens(&mut inner);
        if let Some(prev) = old.device.as_ref().and_then(|d| inner.devices.get(d)).and_then(|e| e.conn.as_ref()) {
            let _ = prev.tx.send(CoordMsg::Standby { token: None });
        }
        self.save_setting(&Setting { device: chosen.clone(), addr: None });
        if let Some(id) = &chosen
            && let Some(tx) = inner.devices.get(id).and_then(|e| e.conn.as_ref()).map(|c| c.tx.clone())
        {
            self.grant(&mut inner, id, &tx);
        }
        self.broadcast_fallbacks(&inner);
        info!(standby = ?chosen, "standby chosen");
        Ok(chosen)
    }

    /// On a worker's hello: tell it where the standby is, and if it is the
    /// standby, give it a fresh token to pull copies with.
    pub(super) fn greet_standby(&self, inner: &mut Inner, id: &str, device: &DeviceInfo, tx: &mpsc::UnboundedSender<CoordMsg>) {
        let s = self.load_setting();
        if s.device.as_deref() == Some(id) && device.can_standby && !self.config.serving_as_standby {
            self.grant(inner, id, tx);
        }
        let addrs = self.fallbacks();
        if !addrs.is_empty() {
            let _ = tx.send(CoordMsg::Fallbacks { addrs });
        }
    }

    /// A new token for the standby (the old ones stop working), sent over its
    /// connection: tokens are stored hashed, so one can't be sent twice.
    fn grant(&self, inner: &mut Inner, id: &str, tx: &mpsc::UnboundedSender<CoordMsg>) {
        self.revoke_standby_tokens(inner);
        let token = random_token();
        let hash = hash_token(&token);
        let name = format!("{TOKEN_PREFIX}{id}");
        let created_ms = now_ms();
        if let Err(e) = self.db().add_token(&hash, &name, Role::Admin, created_ms) {
            warn!(error = %e, "could not store the standby's token");
            return;
        }
        inner.tokens.insert(hash, TokenRec { name, role: Role::Admin, created_ms });
        let _ = tx.send(CoordMsg::Standby { token: Some(token) });
    }

    fn revoke_standby_tokens(&self, inner: &mut Inner) {
        let stale: Vec<String> = inner.tokens.iter().filter(|(_, t)| t.name.starts_with(TOKEN_PREFIX)).map(|(h, _)| h.clone()).collect();
        for h in stale {
            let _ = self.db().delete_token(&h);
            inner.tokens.remove(&h);
        }
    }

    fn broadcast_fallbacks(&self, inner: &Inner) {
        let addrs = self.fallbacks();
        for conn in inner.devices.values().filter_map(|e| e.conn.as_ref()) {
            let _ = conn.tx.send(CoordMsg::Fallbacks { addrs: addrs.clone() });
        }
    }

    /// Whether `token` is a standby's (it may pull copies, nothing else is
    /// asked of it).
    pub fn is_standby_token(&self, token: &str) -> bool {
        let hash = hash_token(token);
        self.lock().tokens.get(&hash).is_some_and(|t| t.name.starts_with(TOKEN_PREFIX))
    }

    /// A copy of the database, unless it hasn't changed since `since`. With
    /// `addr`, the standby says where it would serve from.
    pub fn replica(&self, since: Option<u64>, addr: Option<&str>, dir: &std::path::Path) -> Result<Option<Replica>> {
        if let Some(addr) = addr.map(str::trim).filter(|a| !a.is_empty()) {
            let mut s = self.load_setting();
            if s.device.is_some() && s.addr.as_deref() != Some(addr) {
                s.addr = Some(addr.to_string());
                self.save_setting(&s);
                self.broadcast_fallbacks(&self.lock());
            }
        }
        let version = self.db().change_count() + self.schedules.change_count();
        if since == Some(version) {
            return Ok(None);
        }
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("replica-{}.db", uuid::Uuid::new_v4().simple()));
        let r = self.db().snapshot(&path).and_then(|_| Ok(std::fs::read(&path)?));
        let _ = std::fs::remove_file(&path);
        Ok(Some(Replica { version, bytes: r? }))
    }

    /// The main machine has taken this standby's copy back: stop serving.
    pub fn step_down(&self) -> Result<()> {
        if !self.config.serving_as_standby {
            bail!("this is the main coordinator, not a standby that took over");
        }
        info!("the main machine is back and took its copy; stepping down");
        self.stepped_down.notify_one();
        Ok(())
    }

    /// Resolves once [`step_down`](Self::step_down) is called.
    pub async fn stepped_down(&self) {
        self.stepped_down.notified().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Config;
    use mito_proto::{PROTOCOL_VERSION, WorkerMsg};

    fn device(name: &str, can_standby: bool) -> DeviceInfo {
        DeviceInfo {
            device_id: format!("dev-{name}"),
            name: name.into(),
            platform: mito_proto::Platform::Other,
            os_version: String::new(),
            arch: String::new(),
            hostname: String::new(),
            backends: vec![],
            agents: vec![],
            tags: vec![],
            max_concurrent_jobs: 1,
            reserve_mb: 0,
            worker_version: String::new(),
            remote_share: true,
            can_standby,
            toolchains: vec![],
            workspaces: false,
        }
    }

    fn connect(c: &Coordinator, d: DeviceInfo) -> mpsc::UnboundedReceiver<CoordMsg> {
        let (tx, rx) = mpsc::unbounded_channel();
        let hello = WorkerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            token: c.admin_token.clone(),
            device: d,
            resources: Default::default(),
            running_jobs: vec![],
            paused_jobs: vec![],
        };
        c.worker_connected(hello, tx).unwrap();
        rx
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<CoordMsg>) -> Vec<CoordMsg> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn granted(msgs: &[CoordMsg]) -> Option<String> {
        msgs.iter().rev().find_map(|m| match m {
            CoordMsg::Standby { token } => Some(token.clone().unwrap_or_default()),
            _ => None,
        })
    }

    #[test]
    fn the_standby_gets_a_token_and_everyone_learns_its_address() {
        let c = Coordinator::new(Config::default()).unwrap();
        let mut desk = connect(&c, device("desk", true));
        let mut phone = connect(&c, device("phone", false));
        drain(&mut desk);
        drain(&mut phone);

        assert!(c.set_standby(Some("phone")).unwrap_err().to_string().contains("desktop app"));
        assert_eq!(c.set_standby(Some("desk")).unwrap().as_deref(), Some("dev-desk"));
        let token = granted(&drain(&mut desk)).expect("the standby got a token");
        assert!(c.is_standby_token(&token));
        assert_eq!(c.token_role(&token), Some(Role::Admin));
        assert!(c.list_tokens().iter().all(|t| !t.name.starts_with(TOKEN_PREFIX)), "not listed with people's tokens");
        assert!(c.fallbacks().is_empty(), "no address until it pulls a copy");

        // Its first pull says where it would serve; every worker hears it.
        let dir = std::env::temp_dir().join(format!("mito-replica-test-{}", std::process::id()));
        let r = c.replica(None, Some("192.168.1.9:7070"), &dir).unwrap().expect("a copy");
        assert!(r.bytes.starts_with(b"SQLite format 3\0"));
        assert_eq!(c.fallbacks(), vec!["192.168.1.9:7070".to_string()]);
        assert!(drain(&mut phone).contains(&CoordMsg::Fallbacks { addrs: vec!["192.168.1.9:7070".into()] }));
        assert!(c.replica(Some(r.version), None, &dir).unwrap().is_none(), "nothing changed");
        assert_eq!(c.summary().fallbacks, vec!["192.168.1.9:7070".to_string()]);

        // Reconnecting gets a new token; the old one stops working.
        let mut desk = connect(&c, device("desk", true));
        let fresh = granted(&drain(&mut desk)).unwrap();
        assert_ne!(fresh, token);
        assert!(c.token_role(&token).is_none());

        // No standby: its token goes, and so does the fallback.
        c.set_standby(None).unwrap();
        assert_eq!(granted(&drain(&mut desk)).as_deref(), Some(""));
        assert!(c.token_role(&fresh).is_none());
        assert!(c.fallbacks().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_leaves_out_finished_jobs_output_and_reopens_as_a_coordinator() {
        let dir = std::env::temp_dir().join(format!("mito-replica-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = Coordinator::new(Config { db_path: Some(dir.join("main.db")), ..Default::default() }).unwrap();
        let job = c.submit(mito_proto::JobSpec::new(mito_proto::JobKind::Command { program: "echo".into(), args: vec![] })).unwrap();
        let r = c.replica(None, None, &dir).unwrap().unwrap();
        std::fs::write(dir.join("copy.db"), &r.bytes).unwrap();
        let standby = Coordinator::new(Config { db_path: Some(dir.join("copy.db")), serving_as_standby: true, ..Default::default() }).unwrap();
        assert_eq!(standby.job(&job.id).unwrap().state, mito_proto::JobState::Queued);
        assert_eq!(standby.token_role(&c.admin_token), Some(Role::Admin), "the same tokens work there");
        assert!(standby.summary().serving_as_standby);
        assert!(standby.set_standby(None).is_err());
        assert!(c.step_down().is_err(), "the main coordinator has nothing to step down from");
        standby.step_down().unwrap();
        drop(standby);
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
