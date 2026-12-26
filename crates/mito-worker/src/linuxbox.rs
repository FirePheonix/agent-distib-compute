//! The Linux box: a Linux userland inside a directory, for phones.
//!
//! A phone has no `apt`, no `npm`, often no `git`. The box is an Ubuntu
//! filesystem (`rootfs/`) that jobs run inside through `proot`, which makes a
//! directory look like `/` by intercepting system calls. No root is needed and
//! the kernel is untouched. See `docs/linux-box.md`.
//!
//! This file has no Android-only code, so the command line it builds is unit
//! tested everywhere; only running it needs a phone (or a Linux machine with
//! proot).

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use mito_proto::{JobKind, JobSpec, agents};

/// Where the box lives and which proot runs it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxConfig {
    /// Holds `rootfs/`, `tmp/` and the `ready` marker.
    pub dir: PathBuf,
    /// The proot executable.
    pub proot: PathBuf,
    /// proot's loader. Without it proot writes one to a temp directory and
    /// executes it, which Android refuses for files in app storage.
    pub loader: Option<PathBuf>,
}

/// `/root/.local/bin` first: where Claude Code's own installer puts it.
pub const GUEST_PATH: &str = "/root/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Where the box sees the worker's record of a job's starting files.
pub const RECORD: &str = "/mito-record";

/// Guest directories agent installers put their programs in: npm's global
/// bin (Node lives in /usr/local), the distribution's, and the per-user ones.
const AGENT_DIRS: &[&str] = &["/usr/local/bin", "/root/.local/bin", "/usr/bin", "/root/.npm-global/bin", "/root/.opencode/bin"];

impl BoxConfig {
    pub fn rootfs(&self) -> PathBuf {
        self.dir.join("rootfs")
    }

    pub fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    fn marker(&self) -> PathBuf {
        self.dir.join("ready")
    }

    /// The filesystem is unpacked and proot is there to run it.
    pub fn is_installed(&self) -> bool {
        self.marker().is_file() && self.proot.is_file()
    }

    /// The proot arguments for a job: everything after the executable.
    ///
    /// `ws` is the job's workspace on the host; the job sees it at `/workspace`.
    /// An agent is found through the guest's PATH, where its installer put it.
    pub fn args(&self, spec: &JobSpec, ws: &Path) -> Result<Vec<OsString>, String> {
        let mut a = self.base_args(ws)?;
        match &spec.kind {
            JobKind::Command { program, args } => {
                a.push(program.into());
                a.extend(args.iter().map(OsString::from));
            }
            JobKind::Shell { script } => {
                a.extend(["/bin/sh".into(), "-c".into(), script.into()]);
            }
            JobKind::Agent { agent, prompt, args } => {
                let argv = agents::job_args(spec, agent, prompt, args);
                a.extend(["/usr/bin/env".into(), agent.into()]);
                a.extend(argv.into_iter().map(OsString::from));
            }
        }
        Ok(a)
    }

    /// The proot arguments to run `argv` (program first) in the workspace.
    pub fn argv_args(&self, argv: &[String], ws: &Path) -> Result<Vec<OsString>, String> {
        let mut a = self.base_args(ws)?;
        a.extend(argv.iter().map(OsString::from));
        Ok(a)
    }

    /// The command that runs the box's git with `record`, the worker's own
    /// repository on the host, at [`RECORD`]. The phone itself has no git.
    pub fn git_command(&self, args: &[&str], ws: &Path, record: &Path) -> Result<tokio::process::Command, String> {
        Ok(self.wrap(self.git_args(args, ws, record)?))
    }

    fn git_args(&self, args: &[&str], ws: &Path, record: &Path) -> Result<Vec<OsString>, String> {
        if record.to_string_lossy().contains(':') {
            return Err(format!("the path {} contains ':', which the Linux box can't mount", record.display()));
        }
        let mut a = self.base_args(ws)?;
        let mut bind = record.as_os_str().to_owned();
        bind.push(":");
        bind.push(RECORD);
        a.extend(["-b".into(), bind, "git".into()]);
        a.extend(args.iter().map(OsString::from));
        Ok(a)
    }

    /// Everything up to the program: the filesystem, its binds, the workspace.
    fn base_args(&self, ws: &Path) -> Result<Vec<OsString>, String> {
        // proot reads `host:guest`; a ':' in the host path would split it wrongly
        // and could bind some other directory.
        if ws.to_string_lossy().contains(':') {
            return Err(format!("the workspace path {} contains ':', which the Linux box can't mount", ws.display()));
        }
        let mut a: Vec<OsString> = Vec::new();
        let mut push = |s: &str| a.push(s.into());
        // Children die with proot; pretend to be root (apt and npm expect it);
        // hard links aren't allowed in app storage, so emulate them.
        push("--kill-on-exit");
        push("--link2symlink");
        push("-0");
        push("-L");
        push("-r");
        a.push(self.rootfs().into());
        for b in ["/dev", "/proc", "/sys", "/proc/self/fd:/dev/fd", "/dev/urandom:/dev/random"] {
            a.push("-b".into());
            a.push(b.into());
        }
        a.push("-b".into());
        let mut ws_bind = ws.as_os_str().to_owned();
        ws_bind.push(":/workspace");
        a.push(ws_bind);
        a.push("-w".into());
        a.push("/workspace".into());
        Ok(a)
    }

    /// The agents installed in the box, as (kind, path inside the box).
    pub fn agents(&self) -> Vec<(String, String)> {
        let root = self.rootfs();
        let mut out = Vec::new();
        for def in agents::KNOWN {
            let found = def.binaries.iter().flat_map(|b| AGENT_DIRS.iter().map(move |d| format!("{d}/{b}"))).find(|guest| {
                // npm links its programs, so a symlink counts; it isn't followed.
                safe_join(&root, guest.trim_start_matches('/')).and_then(|p| fs::symlink_metadata(p).ok()).is_some_and(|m| m.is_file() || m.is_symlink())
            });
            if let Some(guest) = found {
                out.push((def.kind.to_string(), guest));
            }
        }
        out
    }

    /// Of `kinds` (agents in the box), the ones not signed in there. As on a
    /// computer, only Claude is judged, from the box's own home folder.
    pub fn signed_out(&self, kinds: &[String]) -> Vec<String> {
        let home = self.rootfs().join("root");
        kinds.iter().filter(|k| k.as_str() == "claude" && !crate::signin::claude_signed_in(&|_| None, Some(&home))).cloned().collect()
    }

    /// The command that runs the job. The environment is cleared: Android's
    /// variables (`LD_LIBRARY_PATH`, `ANDROID_ROOT`…) must not reach glibc
    /// programs. The caller adds the job's own variables afterwards.
    pub fn command(&self, spec: &JobSpec, ws: &Path) -> Result<tokio::process::Command, String> {
        Ok(self.wrap(self.args(spec, ws)?))
    }

    /// The command that runs `argv` in the box, the same way as a job.
    pub fn argv_command(&self, argv: &[String], ws: &Path) -> Result<tokio::process::Command, String> {
        Ok(self.wrap(self.argv_args(argv, ws)?))
    }

    fn wrap(&self, args: Vec<OsString>) -> tokio::process::Command {
        let _ = fs::create_dir_all(self.tmp());
        let mut c = tokio::process::Command::new(&self.proot);
        c.args(args)
            .env_clear()
            .env("PROOT_TMP_DIR", self.tmp())
            .env("PATH", GUEST_PATH)
            .env("HOME", "/root")
            .env("USER", "root")
            .env("LANG", "C.UTF-8")
            .env("TERM", "xterm-256color")
            .env("TMPDIR", "/tmp");
        if let Some(l) = &self.loader {
            c.env("PROOT_LOADER", l);
        }
        c
    }

    /// Disk the box takes, in MB (0 when not installed).
    pub fn size_mb(&self) -> u64 {
        dir_size(&self.dir) / (1024 * 1024)
    }

    /// Delete the box: the filesystem and everything installed into it.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// What `install` reports while it works.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Verifying,
    Unpacking { files: u64 },
    Done { files: u64 },
}

/// Check `archive` against `sha256` (lowercase hex) and unpack it as the box's
/// filesystem. The old filesystem, if any, is replaced only once the new one is
/// complete, so a failure leaves nothing half-installed.
pub fn install(cfg: &BoxConfig, archive: &Path, sha256: &str, mut progress: impl FnMut(Progress)) -> Result<u64, String> {
    progress(Progress::Verifying);
    let got = hash_file(archive).map_err(|e| format!("can't read {}: {e}", archive.display()))?;
    if !got.eq_ignore_ascii_case(sha256.trim()) {
        return Err(format!("the download is corrupt or not the expected file (sha256 {got}, wanted {})", sha256.trim()));
    }

    fs::create_dir_all(&cfg.dir).map_err(|e| e.to_string())?;
    let staging = cfg.dir.join("rootfs.partial");
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_file(cfg.marker());
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let files = match unpack(archive, &staging, &mut progress) {
        Ok((n, skipped)) => {
            if skipped > 0 {
                tracing::warn!(skipped, "skipped unsafe or unsupported entries in the Linux box archive");
            }
            n
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("unpacking failed: {e}"));
        }
    };
    if let Err(e) = configure(&staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("configuring the filesystem failed: {e}"));
    }

    let live = cfg.rootfs();
    let _ = fs::remove_dir_all(&live);
    if let Err(e) = fs::rename(&staging, &live) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e.to_string());
    }
    fs::write(cfg.marker(), format!("{sha256}\n")).map_err(|e| e.to_string())?;
    progress(Progress::Done { files });
    Ok(files)
}

fn hash_file(p: &Path) -> io::Result<String> {
    let mut f = fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// True when `path` (which must be under `root`) passes through a symlink
/// below `root`. Components that don't exist yet are fine.
pub(crate) fn crosses_symlink(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let mut cur = root.to_path_buf();
    for part in rel.components() {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

/// `rel` inside `root`, only if it is reached without going through a symlink.
fn plain_join(root: &Path, rel: &str) -> Option<PathBuf> {
    safe_join(root, rel).filter(|p| !crosses_symlink(root, p))
}

/// Hard-link (or copy) `target` to `name`, both inside `dst`. Refuses, and
/// returns false, when either path goes through a symlink the archive made,
/// or when the source isn't a regular file: otherwise `evil -> /` followed by
/// a link entry through `evil/` would read or write outside the filesystem.
fn link_entry(dst: &Path, name: &str, target: &str) -> io::Result<bool> {
    let (Some(from), Some(to)) = (plain_join(dst, target), plain_join(dst, name)) else { return Ok(false) };
    if !fs::symlink_metadata(&from).is_ok_and(|m| m.file_type().is_file()) {
        return Ok(false);
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    // Replace what is there; remove_file on a symlink removes the link itself.
    if fs::symlink_metadata(&to).is_ok_and(|m| m.file_type().is_dir()) {
        return Ok(false);
    }
    let _ = fs::remove_file(&to);
    // App storage may refuse hard links: link if allowed, else copy.
    if fs::hard_link(&from, &to).is_err() {
        fs::copy(&from, &to)?;
    }
    Ok(true)
}

/// Returns (entries written, entries skipped as unsafe).
fn unpack(archive: &Path, dst: &Path, progress: &mut impl FnMut(Progress)) -> io::Result<(u64, u64)> {
    let mut tar = tar::Archive::new(GzDecoder::new(io::BufReader::new(fs::File::open(archive)?)));
    tar.set_preserve_permissions(true);
    tar.set_unpack_xattrs(false);
    tar.set_preserve_ownerships(false);
    let mut files = 0u64;
    let mut skipped = 0u64;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_hard_link() {
            let (Some(name), Some(target)) = (entry.path()?.to_str().map(str::to_owned), entry.link_name()?.and_then(|t| t.to_str().map(str::to_owned)))
            else {
                skipped += 1;
                continue;
            };
            if link_entry(dst, &name, &target)? {
                files += 1;
            } else {
                skipped += 1;
            }
        } else if kind.is_character_special() || kind.is_block_special() || kind.is_fifo() {
            // Device nodes need root; proot binds the real /dev instead.
            continue;
        } else {
            // tar errors (failing the install) on a parent that leads outside,
            // and on a directory entry where a symlink already stands; an
            // entry written through or onto a symlink is skipped instead.
            let place_ok = safe_join(dst, &entry.path()?.to_string_lossy()).is_some_and(|p| {
                p.parent().is_none_or(|parent| !crosses_symlink(dst, parent))
                    && !(kind.is_dir() && fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()))
            });
            if !place_ok || !entry.unpack_in(dst)? {
                skipped += 1;
                continue;
            }
            files += 1;
            // Let the owner always read and write what it unpacked, so later
            // extraction into a read-only directory and `apt` both work.
            // set_permissions follows symlinks, so only touch a real file or
            // directory reached without passing through a symlink.
            #[cfg(unix)]
            if kind.is_file() || kind.is_dir() {
                use std::os::unix::fs::PermissionsExt;
                if let Some(p) = plain_join(dst, &entry.path()?.to_string_lossy())
                    && let Ok(meta) = fs::symlink_metadata(&p)
                    && (meta.file_type().is_file() || meta.file_type().is_dir())
                {
                    let mode = meta.permissions().mode();
                    let want = if kind.is_dir() { mode | 0o700 } else { mode | 0o600 };
                    if want != mode {
                        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(want));
                    }
                }
            }
        }
        if files.is_multiple_of(500) {
            progress(Progress::Unpacking { files });
        }
    }
    Ok((files, skipped))
}

/// `root` + `rel`, refusing paths that climb out of `root`.
fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for part in Path::new(rel).components() {
        match part {
            std::path::Component::Normal(p) => out.push(p),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Make a stock Ubuntu Base usable under proot on a phone.
fn configure(root: &Path) -> io::Result<()> {
    // Android has no /etc/resolv.conf an app can hand to a guest.
    let etc = root.join("etc");
    fs::create_dir_all(&etc)?;
    fs::write(etc.join("resolv.conf"), "nameserver 1.1.1.1\nnameserver 8.8.8.8\n")?;
    // apt drops to the `_apt` user to download; setgroups doesn't work in
    // proot, so keep it as root.
    let conf = etc.join("apt/apt.conf.d");
    fs::create_dir_all(&conf)?;
    fs::write(conf.join("99mito"), "APT::Sandbox::User \"root\";\nAcquire::Retries \"3\";\n")?;
    // Start without the "can't resolve host" noise.
    let hosts = etc.join("hosts");
    if !hosts.exists() {
        fs::write(hosts, "127.0.0.1 localhost\n::1 localhost\n")?;
    }
    fs::create_dir_all(root.join("workspace"))?;
    fs::create_dir_all(root.join("tmp"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path) -> BoxConfig {
        BoxConfig { dir: dir.to_path_buf(), proot: dir.join("proot"), loader: Some(PathBuf::from("/lib/libproot-loader.so")) }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mito-box-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn strs(a: &[OsString]) -> Vec<String> {
        a.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn shell_job_runs_in_the_box_with_the_workspace_mounted() {
        let c = cfg(Path::new("/box"));
        let a = strs(&c.args(&JobSpec::shell("npm test"), Path::new("/w/job1")).unwrap());
        let joined = a.join(" ");
        assert!(joined.starts_with("--kill-on-exit --link2symlink -0 -L -r "), "{joined}");
        assert!(a.contains(&"-b".to_string()) && a.contains(&"/w/job1:/workspace".to_string()));
        assert_eq!(&a[a.len() - 5..], ["-w", "/workspace", "/bin/sh", "-c", "npm test"]);
    }

    #[test]
    fn command_job_passes_program_and_arguments() {
        let c = cfg(Path::new("/box"));
        let spec = JobSpec { kind: JobKind::Command { program: "git".into(), args: vec!["status".into(), "-s".into()] }, ..JobSpec::shell("") };
        let a = strs(&c.args(&spec, Path::new("/w/j")).unwrap());
        assert_eq!(&a[a.len() - 3..], ["git", "status", "-s"]);
    }

    #[test]
    fn workspace_paths_with_a_colon_are_refused() {
        let c = cfg(Path::new("/box"));
        let e = c.args(&JobSpec::shell("true"), Path::new("/w/a:/etc")).unwrap_err();
        assert!(e.contains("':'"), "{e}");
    }

    #[test]
    fn install_into_a_missing_dir_never_leaves_a_partial_directory() {
        let d = scratch("partial");
        let archive = d.join("bad.tar.gz");
        // Valid gzip of something that isn't a tar, with a real hash.
        let mut gz = flate2::write::GzEncoder::new(fs::File::create(&archive).unwrap(), flate2::Compression::fast());
        io::Write::write_all(&mut gz, &[0xffu8; 2048]).unwrap();
        gz.finish().unwrap();
        let c = cfg(&d.join("missing/box")); // the directory doesn't exist yet
        let r = install(&c, &archive, &sha_of(&archive), |_| {});
        assert_eq!(r.is_ok(), c.rootfs().exists(), "{r:?}");
        assert!(!c.dir.join("rootfs.partial").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    fn after_workdir(a: &[OsString]) -> Vec<String> {
        let at = a.iter().position(|x| x == "/workspace" ).unwrap();
        // "-w /workspace" is the last option; what follows is the program.
        let at = a.iter().skip(at + 1).position(|x| x == "/workspace").map(|p| p + at + 1).unwrap_or(at);
        a[at + 1..].iter().map(|x| x.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn agents_run_inside_the_box_through_its_path() {
        let c = cfg(Path::new("/box"));
        let spec = JobSpec { kind: JobKind::Agent { agent: "claude".into(), prompt: "hi".into(), args: vec![] }, ..JobSpec::shell("") };
        let mut want = vec!["/usr/bin/env".to_string(), "claude".to_string()];
        want.extend(mito_proto::agents::job_args(&spec, "claude", "hi", &[]));
        assert!(want.contains(&"--allowedTools=Edit(./**)".to_string()), "nobody is there to allow its edits");
        assert_eq!(after_workdir(&c.args(&spec, Path::new("/w/j")).unwrap()), want);
    }

    #[test]
    fn an_agent_in_the_box_can_resume_its_session() {
        let c = cfg(Path::new("/box"));
        let mut spec = JobSpec { kind: JobKind::Agent { agent: "claude".into(), prompt: "go on".into(), args: vec![] }, ..JobSpec::shell("") };
        spec.resume_session = Some("s1".into());
        let a = after_workdir(&c.args(&spec, Path::new("/w/j")).unwrap());
        assert!(a.windows(2).any(|w| w == ["--resume", "s1"]), "{a:?}");
    }

    #[test]
    fn any_program_can_run_in_the_box() {
        let c = cfg(Path::new("/box"));
        let argv: Vec<String> = ["git", "clone", "--", "https://example.com/r.git", "."].map(String::from).to_vec();
        assert_eq!(after_workdir(&c.argv_args(&argv, Path::new("/w/j")).unwrap()), argv);
    }

    #[test]
    fn the_guest_path_has_user_installs() {
        assert!(GUEST_PATH.split(':').any(|p| p == "/root/.local/bin"));
    }

    #[test]
    fn finds_the_agents_installed_in_the_box() {
        let d = scratch("agents");
        let c = cfg(&d);
        assert!(c.agents().is_empty());
        for p in ["rootfs/usr/local/bin", "rootfs/root/.local/bin", "rootfs/usr/bin"] {
            fs::create_dir_all(d.join(p)).unwrap();
        }
        fs::write(d.join("rootfs/usr/local/bin/claude"), "#!/usr/bin/env node").unwrap();
        fs::write(d.join("rootfs/root/.local/bin/codex"), "").unwrap();
        fs::create_dir_all(d.join("rootfs/usr/bin/gemini")).unwrap(); // a directory isn't a program
        assert_eq!(c.agents(), vec![("claude".to_string(), "/usr/local/bin/claude".to_string()), ("codex".to_string(), "/root/.local/bin/codex".to_string())]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_npm_link_counts_without_being_followed() {
        // npm installs `claude` as ../lib/node_modules/…/claude.exe, relative to the box.
        let d = scratch("npmlink");
        let c = cfg(&d);
        fs::create_dir_all(d.join("rootfs/usr/local/bin")).unwrap();
        std::os::unix::fs::symlink("../lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe", d.join("rootfs/usr/local/bin/claude")).unwrap();
        assert_eq!(c.agents(), vec![("claude".to_string(), "/usr/local/bin/claude".to_string())]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn claude_in_the_box_is_judged_by_the_box_home() {
        let d = scratch("boxsignin");
        let c = cfg(&d);
        let kinds = vec!["claude".to_string(), "codex".to_string()];
        assert_eq!(c.signed_out(&kinds), vec!["claude".to_string()]);
        fs::create_dir_all(d.join("rootfs/root/.claude")).unwrap();
        fs::write(d.join("rootfs/root/.claude/.credentials.json"), "{}").unwrap();
        assert!(c.signed_out(&kinds).is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn android_variables_do_not_reach_the_guest() {
        let c = cfg(Path::new("/box"));
        let cmd = c.command(&JobSpec::shell("true"), Path::new("/w/j")).unwrap();
        let envs: std::collections::HashMap<String, Option<String>> =
            cmd.as_std().get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
        assert_eq!(envs["PROOT_LOADER"].as_deref(), Some("/lib/libproot-loader.so"));
        assert_eq!(envs["HOME"].as_deref(), Some("/root"));
        assert_eq!(envs["PATH"].as_deref(), Some(GUEST_PATH));
        assert!(!envs.contains_key("LD_LIBRARY_PATH"));
    }

    #[test]
    fn installed_needs_the_marker_and_proot() {
        let d = scratch("installed");
        let c = cfg(&d);
        assert!(!c.is_installed());
        fs::write(c.marker(), "x").unwrap();
        assert!(!c.is_installed(), "no proot yet");
        fs::write(&c.proot, "").unwrap();
        assert!(c.is_installed());
        c.remove().unwrap();
        assert!(!c.is_installed());
        c.remove().unwrap(); // removing twice is fine
    }

    #[test]
    fn paths_cannot_climb_out_of_the_root() {
        let r = Path::new("/r");
        assert_eq!(safe_join(r, "./usr/bin/env"), Some(PathBuf::from("/r/usr/bin/env")));
        assert_eq!(safe_join(r, "../etc/passwd"), None);
        assert_eq!(safe_join(r, "/etc/passwd"), None);
    }

    /// A tiny rootfs as a .tar.gz, built in memory.
    fn sample_archive(path: &Path) {
        let gz = flate2::write::GzEncoder::new(fs::File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let dir = |b: &mut tar::Builder<_>, p: &str, mode| {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Directory);
            h.set_mode(mode);
            h.set_size(0);
            b.append_data(&mut h, p, io::empty()).unwrap();
        };
        let file = |b: &mut tar::Builder<_>, p: &str, body: &[u8], mode| {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(mode);
            b.append_data(&mut h, p, body).unwrap();
        };
        dir(&mut b, "./", 0o755);
        dir(&mut b, "./etc/", 0o755);
        dir(&mut b, "./usr/", 0o555); // read-only, then written into below
        dir(&mut b, "./usr/bin/", 0o755);
        file(&mut b, "./etc/os-release", b"NAME=Ubuntu\n", 0o644);
        file(&mut b, "./usr/bin/tool", b"#!/bin/sh\necho hi\n", 0o755);
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Link);
        link.set_size(0);
        b.append_link(&mut link, "./usr/bin/tool2", "./usr/bin/tool").unwrap();
        let mut sym = tar::Header::new_gnu();
        sym.set_entry_type(tar::EntryType::Symlink);
        sym.set_size(0);
        b.append_link(&mut sym, "./bin", "usr/bin").unwrap();
        b.into_inner().unwrap().finish().unwrap();
    }

    fn sha_of(p: &Path) -> String {
        hash_file(p).unwrap()
    }

    #[test]
    fn install_verifies_unpacks_and_configures() {
        let d = scratch("install");
        let archive = d.join("root.tar.gz");
        sample_archive(&archive);
        let c = cfg(&d.join("box"));
        fs::create_dir_all(&c.dir).unwrap();
        fs::write(&c.proot, "").unwrap();

        let mut seen = vec![];
        let files = install(&c, &archive, &sha_of(&archive), |p| seen.push(p)).unwrap();
        assert!(files >= 6, "{files}");
        assert_eq!(seen.first(), Some(&Progress::Verifying));
        assert!(matches!(seen.last(), Some(Progress::Done { .. })));
        assert!(c.is_installed());
        let root = c.rootfs();
        assert_eq!(fs::read_to_string(root.join("etc/os-release")).unwrap(), "NAME=Ubuntu\n");
        assert_eq!(fs::read_to_string(root.join("usr/bin/tool2")).unwrap(), "#!/bin/sh\necho hi\n", "hard link kept or copied");
        assert!(fs::read_to_string(root.join("etc/resolv.conf")).unwrap().contains("1.1.1.1"));
        assert!(fs::read_to_string(root.join("etc/apt/apt.conf.d/99mito")).unwrap().contains("Sandbox"));
        assert!(root.join("workspace").is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(root.join("usr")).unwrap().permissions().mode();
            assert_eq!(mode & 0o700, 0o700, "owner can write the directory the archive made read-only");
            assert_eq!(fs::read_link(root.join("bin")).unwrap(), PathBuf::from("usr/bin"));
        }
        assert!(c.size_mb() < 5);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_corrupt_download_installs_nothing() {
        let d = scratch("corrupt");
        let archive = d.join("root.tar.gz");
        sample_archive(&archive);
        let c = cfg(&d.join("box"));
        let err = install(&c, &archive, &"0".repeat(64), |_| {}).unwrap_err();
        assert!(err.contains("corrupt"), "{err}");
        assert!(!c.rootfs().exists() && !c.dir.join("rootfs.partial").exists());
        assert!(!c.is_installed());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_failed_reinstall_keeps_the_old_filesystem() {
        let d = scratch("reinstall");
        let archive = d.join("root.tar.gz");
        sample_archive(&archive);
        let c = cfg(&d.join("box"));
        fs::create_dir_all(&c.dir).unwrap();
        fs::write(&c.proot, "").unwrap();
        install(&c, &archive, &sha_of(&archive), |_| {}).unwrap();
        // Same file, wrong hash: refused before anything is touched.
        assert!(install(&c, &archive, &"f".repeat(64), |_| {}).is_err());
        assert!(c.rootfs().join("etc/os-release").is_file());
        assert!(c.is_installed());
        fs::remove_dir_all(&d).unwrap();
    }

    /// Build an archive from raw (kind, name, target-or-body) steps.
    #[cfg(unix)]
    fn crafted_archive(path: &Path, steps: &[(tar::EntryType, &str, &str)]) {
        let gz = flate2::write::GzEncoder::new(fs::File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (kind, name, extra) in steps {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*kind);
            h.set_mode(0o644);
            match kind {
                tar::EntryType::Symlink | tar::EntryType::Link => {
                    h.set_size(0);
                    b.append_link(&mut h, name, extra).unwrap();
                }
                tar::EntryType::Directory => {
                    h.set_mode(0o500);
                    h.set_size(0);
                    b.append_data(&mut h, name, io::empty()).unwrap();
                }
                _ => {
                    h.set_size(extra.len() as u64);
                    b.append_data(&mut h, name, extra.as_bytes()).unwrap();
                }
            }
        }
        b.into_inner().unwrap().finish().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_through_symlinks_cannot_reach_outside_the_rootfs() {
        use std::os::unix::fs::PermissionsExt;
        use tar::EntryType::{Link, Regular, Symlink, Directory};
        let d = scratch("evil");
        let outside = d.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), "hunter2").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o500)).unwrap();
        let out = outside.to_str().unwrap();
        let archive = d.join("evil.tar.gz");
        crafted_archive(
            &archive,
            &[
                (Regular, "./ok", "fine"),
                (Symlink, "./evil", out),
                // write through the symlink
                (Link, "./evil/planted", "./ok"),
                // read through the symlink
                (Link, "./stolen", "./evil/secret"),
                // a directory entry under the symlink (permission fixup)
                (Directory, "./evil/", ""),
                (Regular, "./evil/file", "x"),
                // a link whose source is a symlink, not a file
                (Link, "./viasym", "./evil"),
                (Link, "./fine-link", "./ok"),
            ],
        );
        let c = cfg(&d.join("box"));
        fs::create_dir_all(&c.dir).unwrap();
        fs::write(&c.proot, "").unwrap();
        install(&c, &archive, &sha_of(&archive), |_| {}).unwrap();

        let names: Vec<_> = fs::read_dir(&outside).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["secret"], "nothing was created outside");
        assert_eq!(fs::read_to_string(outside.join("secret")).unwrap(), "hunter2");
        assert_eq!(fs::metadata(&outside).unwrap().permissions().mode() & 0o777, 0o500, "outside permissions untouched");
        let root = c.rootfs();
        assert!(!root.join("stolen").exists(), "no copy of a file from outside");
        assert!(!root.join("viasym").exists());
        assert_eq!(fs::read_to_string(root.join("fine-link")).unwrap(), "fine", "ordinary links still work");
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn crossing_a_symlink_is_detected() {
        let d = scratch("cross");
        fs::create_dir_all(d.join("a/b")).unwrap();
        assert!(!crosses_symlink(&d, &d.join("a/b/new/deeper")));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", d.join("l")).unwrap();
            assert!(crosses_symlink(&d, &d.join("l")));
            assert!(crosses_symlink(&d, &d.join("l/etc/passwd")));
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn its_git_sees_the_workspace_and_the_workers_record() {
        let b = BoxConfig { dir: "/data/box".into(), proot: "/lib/libproot.so".into(), loader: None };
        let a = b.git_args(&["--git-dir=/mito-record", "write-tree"], Path::new("/data/ws/j1"), Path::new("/data/snapshots/j1")).unwrap();
        let a: Vec<String> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(a.windows(2).any(|w| w == ["-b", "/data/ws/j1:/workspace"]), "{a:?}");
        assert!(a.windows(2).any(|w| w == ["-b", "/data/snapshots/j1:/mito-record"]), "{a:?}");
        assert_eq!(&a[a.len() - 3..], ["git", "--git-dir=/mito-record", "write-tree"]);
        assert!(b.git_args(&[], Path::new("/ws"), Path::new("/a:b")).is_err());
    }
}
