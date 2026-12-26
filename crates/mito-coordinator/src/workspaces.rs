//! Workspaces: a folder on this machine, with one or several projects in it,
//! that jobs on every device work on.
//!
//! A `MITO.md` at the top of a folder makes it a workspace. When a job in it
//! starts, its device asks here for the folder as it is at that moment, work
//! that isn't committed included, and gets only what it doesn't have yet (a
//! git bundle). What the job changed comes back as a patch, which
//! [`Workspaces::apply`] puts into the folder.
//!
//! The snapshots live in a repository of our own next to the database, never
//! in the projects' own `.git`. Files the projects ignore are left out, and so
//! are files that look like secrets unless a project tracks them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use mito_proto::workspace::{MARKER, marker_name, marker_text, name_from};
use serde::{Deserialize, Serialize};

/// Bytes as they are: no line-ending changes, filters or LFS, whatever a
/// project's own `.gitattributes` says, so a patch fits the files it was made from.
const RAW: &str = "* -text -filter -ident -working-tree-encoding\n";
/// Untracked files above this are left out.
const BIG: u64 = 50 << 20;
/// Snapshots that devices may still hold, so they only fetch the difference.
const KEEP: usize = 30;
/// Never sent when untracked, even if a project forgot to ignore them.
const SKIP: [&str; 9] = ["node_modules/", "target/", ".venv/", "venv/", "__pycache__/", ".next/", ".gradle/", ".DS_Store", "Thumbs.db"];

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Entry {
    name: String,
    path: PathBuf,
    /// Jobs whose changes were put into the folder, and when.
    #[serde(default)]
    applied: BTreeMap<String, i64>,
    /// Changes of jobs that finished after this go in by themselves.
    #[serde(default)]
    auto_since: Option<i64>,
    /// What else happened to jobs' changes.
    #[serde(default)]
    notes: BTreeMap<String, Note>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    /// Nothing is left to decide.
    #[serde(default)]
    pub closed: bool,
    /// The job that is putting the changes on top of newer ones.
    #[serde(default)]
    pub combining: Option<String>,
}

impl Note {
    pub fn problem(text: String) -> Note {
        Note { text, closed: false, combining: None }
    }
}

#[derive(Debug)]
pub enum ApplyError {
    /// The files changed in the meantime and the two can't be merged.
    Conflict(String),
    Other(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for ApplyError {
    fn from(e: E) -> Self {
        ApplyError::Other(e.into())
    }
}

pub struct Workspaces {
    dir: PathBuf,
    list: Mutex<Vec<Entry>>,
    /// One snapshot or apply at a time: they share an index.
    busy: Mutex<()>,
}

/// Untracked files that must not leave this machine.
fn secret(path: &str) -> bool {
    let f = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let example = [".example", ".sample", ".template"].iter().any(|e| f.ends_with(e));
    (f == ".env" || f.starts_with(".env.")) && !example
        || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"].iter().any(|e| f.ends_with(e))
        || ["id_rsa", "id_ed25519", "id_ecdsa", ".npmrc", ".netrc", "credentials.json"].contains(&f.as_str())
}

fn command(cwd: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(cwd).stderr(Stdio::piped()).stdout(Stdio::piped()).stdin(Stdio::null());
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX", "GIT_OBJECT_DIRECTORY"] {
        c.env_remove(k);
    }
    c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
    c.args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false", "-c", "core.longpaths=true"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

fn run(mut c: Command, input: Option<&[u8]>) -> Result<Vec<u8>> {
    if input.is_some() {
        c.stdin(Stdio::piped());
    }
    let mut child = c.spawn().context("git isn't installed on this computer; workspaces need it")?;
    let feed = input.map(|i| (child.stdin.take().expect("piped"), i.to_vec()));
    let feeder = feed.map(|(mut to, i)| std::thread::spawn(move || drop(to.write_all(&i))));
    let out = child.wait_with_output()?;
    if let Some(f) = feeder {
        let _ = f.join();
    }
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

fn text(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).trim().to_string()
}

/// NUL-separated paths. One that isn't UTF-8 is left out.
fn paths(b: &[u8]) -> impl Iterator<Item = &str> {
    b.split(|c| *c == 0).filter(|p| !p.is_empty()).filter_map(|p| std::str::from_utf8(p).ok())
}

fn joined<'a>(p: impl Iterator<Item = &'a String>) -> Vec<u8> {
    p.flat_map(|p| p.bytes().chain([0])).collect()
}

impl Workspaces {
    pub fn open(db_path: Option<&Path>) -> Workspaces {
        let dir = match db_path.and_then(Path::parent) {
            Some(p) => p.join("workspaces"),
            None => std::env::temp_dir().join(format!("mito-workspaces-{}", mito_proto::new_id())),
        };
        let list = std::fs::read_to_string(dir.join("list.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Workspaces { dir, list: Mutex::new(list), busy: Mutex::new(()) }
    }

    fn save(&self, list: &[Entry]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join("list.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
        Ok(std::fs::rename(tmp, self.dir.join("list.json"))?)
    }

    fn all(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.list.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn entry(&self, name: &str) -> Result<Entry> {
        self.all().iter().find(|e| e.name == name).cloned().with_context(|| format!("there is no workspace called {name}"))
    }

    pub fn exists(&self, name: &str) -> bool {
        self.entry(name).is_ok()
    }

    pub fn applied(&self, name: &str) -> BTreeMap<String, i64> {
        self.entry(name).map(|e| e.applied).unwrap_or_default()
    }

    pub fn names(&self) -> Vec<String> {
        self.all().iter().map(|e| e.name.clone()).collect()
    }

    pub fn notes(&self, name: &str) -> BTreeMap<String, Note> {
        self.entry(name).map(|e| e.notes).unwrap_or_default()
    }

    /// Changes from when on go in by themselves; `None`: the user applies them.
    pub fn auto_since(&self, name: &str) -> Option<i64> {
        self.entry(name).ok()?.auto_since
    }

    fn change(&self, name: &str, f: impl FnOnce(&mut Entry)) -> Result<()> {
        let mut list = self.all();
        f(list.iter_mut().find(|e| e.name == name).with_context(|| format!("there is no workspace called {name}"))?);
        self.save(&list)
    }

    /// From now on: what is waiting already stays for the user to decide.
    pub fn set_auto(&self, name: &str, on: bool) -> Result<()> {
        self.change(name, |e| e.auto_since = on.then(|| e.auto_since.unwrap_or_else(mito_proto::now_ms)))
    }

    pub fn note(&self, name: &str, job: &str, note: Option<Note>) {
        let _ = self.change(name, |e| match note {
            Some(n) => {
                e.notes.insert(job.to_string(), n);
            }
            None => {
                e.notes.remove(job);
            }
        });
    }

    pub fn list(&self) -> Vec<mito_proto::Workspace> {
        let all = self.all().clone();
        all.iter()
            .map(|e| mito_proto::Workspace {
                name: e.name.clone(),
                path: e.path.display().to_string(),
                projects: projects(&e.path),
                missing: !e.path.join(MARKER).is_file(),
                waiting: 0,
                auto: e.auto_since.is_some(),
            })
            .collect()
    }

    /// Make the folder `path` a workspace. It has a `MITO.md`, or with
    /// `create` gets one: only the machine's owner may ask for that.
    pub fn add(&self, path: &str, create: bool) -> Result<String> {
        let path = Path::new(path);
        if !path.is_absolute() {
            bail!("give the folder's full path");
        }
        if create && path.is_dir() && !path.join(MARKER).exists() {
            let name = name_from(&path.file_name().unwrap_or_default().to_string_lossy());
            std::fs::write(path.join(MARKER), marker_text(&name)).with_context(|| format!("cannot write in {}", path.display()))?;
        }
        let Ok(marker) = std::fs::read_to_string(path.join(MARKER)) else {
            bail!("{} has no {MARKER} on the main computer; run `mito workspace init` in the folder there", path.display());
        };
        let name = marker_name(&marker).with_context(|| format!("{MARKER} doesn't start with a name: ---, workspace: my-name, ---"))?;
        let mut list = self.all();
        if let Some(e) = list.iter_mut().find(|e| e.name == name) {
            if e.path != path && e.path.join(MARKER).is_file() {
                bail!("{name} is already the workspace in {}; pick another name in {MARKER}", e.path.display());
            }
            e.path = path.to_path_buf();
        } else {
            list.push(Entry { name: name.clone(), path: path.to_path_buf(), applied: BTreeMap::new(), auto_since: None, notes: BTreeMap::new() });
        }
        self.save(&list)?;
        Ok(name)
    }

    /// Forget a workspace and its snapshots. The folder itself is left alone.
    pub fn remove(&self, name: &str) -> Result<()> {
        self.entry(name)?;
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.all();
        list.retain(|e| e.name != name);
        self.save(&list)?;
        let _ = std::fs::remove_dir_all(self.dir.join(format!("{name}.git")));
        Ok(())
    }

    /// git on our own repository, with the folder as its working tree.
    fn own(&self, e: &Entry) -> Command {
        let mut c = command(&e.path);
        c.arg(format!("--git-dir={}", self.repo(e).display())).arg(format!("--work-tree={}", e.path.display()));
        c.args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"]);
        for who in ["GIT_AUTHOR", "GIT_COMMITTER"] {
            c.env(format!("{who}_NAME"), "Mitochondria").env(format!("{who}_EMAIL"), "workspace@mitochondria.invalid");
        }
        c
    }

    fn repo(&self, e: &Entry) -> PathBuf {
        self.dir.join(format!("{}.git", e.name))
    }

    fn git(&self, e: &Entry, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut c = self.own(e);
        c.args(args);
        run(c, input).with_context(|| format!("git {}", args.first().unwrap_or(&"")))
    }

    /// The folder's files, and which of them a project marks as programs.
    fn files(&self, e: &Entry, dir: &Path, prefix: &str, depth: u32, out: &mut BTreeMap<String, bool>) -> Result<()> {
        let mut nested = vec![];
        let own_repo = dir.join(".git").exists();
        if own_repo {
            let mut c = command(dir);
            c.args(["ls-files", "-z", "--stage"]);
            for line in paths(&run(c, None)?) {
                let Some((meta, p)) = line.split_once('\t') else { continue };
                match meta.split(' ').next() {
                    Some("160000") => nested.push(p.to_string()), // a submodule
                    mode => {
                        out.insert(format!("{prefix}{p}"), mode == Some("100755"));
                    }
                }
            }
        }
        let mut c = command(dir);
        if !own_repo {
            // Loose files around the projects: read through an empty index.
            c.arg(format!("--git-dir={}", self.repo(e).display())).arg(format!("--work-tree={}", dir.display()));
            c.env("GIT_INDEX_FILE", self.repo(e).join("no-index"));
        }
        c.args(["ls-files", "-z", "--others", "--exclude-standard"]);
        c.args(SKIP.iter().map(|s| format!("--exclude={s}")));
        for p in paths(&run(c, None)?) {
            if let Some(repo) = p.strip_suffix('/') {
                nested.push(repo.to_string());
            } else if !secret(p) && std::fs::symlink_metadata(dir.join(p)).is_ok_and(|m| m.len() <= BIG) {
                out.insert(format!("{prefix}{p}"), false);
            }
        }
        for n in nested {
            let d = dir.join(&n);
            if depth < 5 && d.join(".git").exists() {
                self.files(e, &d, &format!("{prefix}{n}/"), depth + 1, out)?;
            }
        }
        Ok(())
    }

    /// Record the folder as it is now; returns the snapshot's commit.
    fn snapshot(&self, e: &Entry) -> Result<String> {
        if !e.path.join(MARKER).is_file() {
            bail!("the workspace's folder {} is gone from the main computer", e.path.display());
        }
        let repo = self.repo(e);
        if !repo.join("HEAD").exists() {
            std::fs::create_dir_all(&repo)?;
            let mut c = command(&repo);
            c.args(["init", "--quiet", "--bare", "."]);
            run(c, None)?;
            std::fs::write(repo.join("HEAD"), "ref: refs/heads/main\n")?;
        }
        std::fs::create_dir_all(repo.join("info"))?;
        std::fs::write(repo.join("info/attributes"), RAW)?;
        // Left by a git that was stopped half way; `busy` says none is running.
        let _ = std::fs::remove_file(repo.join("index.lock"));

        let mut files = BTreeMap::new();
        self.files(e, &e.path, "", 0, &mut files)?;
        files.retain(|p, _| std::fs::symlink_metadata(e.path.join(p)).is_ok_and(|m| !m.is_dir()));
        let had = self.git(e, &["ls-files", "-z"], None)?;
        let gone: BTreeSet<String> = paths(&had).filter(|p| !files.contains_key(*p)).map(str::to_string).collect();
        if !gone.is_empty() {
            self.git(e, &["update-index", "-z", "--force-remove", "--stdin"], Some(&joined(gone.iter())))?;
        }
        self.git(e, &["update-index", "-z", "--add", "--remove", "--replace", "--stdin"], Some(&joined(files.keys())))?;
        if cfg!(windows) {
            let programs = joined(files.iter().filter(|(_, x)| **x).map(|(p, _)| p));
            if !programs.is_empty() {
                self.git(e, &["update-index", "-z", "--chmod=+x", "--stdin"], Some(&programs))?;
            }
        }
        let tree = text(self.git(e, &["write-tree"], None)?);
        if let Ok(last) = self.git(e, &["rev-parse", "--quiet", "--verify", "refs/heads/main^{tree}"], None)
            && text(last) == tree
        {
            return Ok(text(self.git(e, &["rev-parse", "refs/heads/main"], None)?));
        }
        // Each snapshot stands alone: devices need the files, not their history.
        let commit = text(self.git(e, &["commit-tree", &tree, "-m", &format!("{} as it is now", e.name)], None)?);
        self.git(e, &["update-ref", "refs/heads/main", &commit], None)?;
        self.git(e, &["update-ref", &format!("refs/snapshots/{:016}", mito_proto::now_ms()), &commit], None)?;
        let refs = text(self.git(e, &["for-each-ref", "--sort=-refname", "--format=%(refname)", "refs/snapshots"], None)?);
        for old in refs.lines().skip(KEEP) {
            self.git(e, &["update-ref", "-d", old], None)?;
        }
        let _ = self.git(e, &["gc", "--auto", "--quiet"], None);
        Ok(commit)
    }

    /// The folder now, for a device that has snapshot `have`: the snapshot's
    /// commit, and a bundle with what it lacks (`None`: it's up to date).
    pub fn bundle(&self, name: &str, have: Option<&str>) -> Result<(String, Option<Vec<u8>>)> {
        let e = self.entry(name)?;
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let commit = self.snapshot(&e)?;
        if have == Some(&commit) {
            return Ok((commit, None));
        }
        let to = self.repo(&e).join("out.bundle");
        let to_arg = to.display().to_string();
        let mut args = vec!["bundle", "create", "--quiet", &to_arg, "refs/heads/main"];
        let not = have
            .filter(|h| h.len() >= 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .filter(|h| self.git(&e, &["cat-file", "-e", &format!("{h}^{{commit}}")], None).is_ok())
            // Its files as well: snapshots share no history to tell git that.
            .map(|h| [format!("^{h}"), format!("^{h}^{{tree}}")]);
        args.extend(not.iter().flatten().map(String::as_str));
        self.git(&e, &args, None)?;
        let bytes = std::fs::read(&to)?;
        let _ = std::fs::remove_file(&to);
        Ok((commit, Some(bytes)))
    }

    /// Put a job's patch into the folder: all of it, or nothing.
    pub fn apply(&self, name: &str, job: &str, patch: &[u8], check: bool) -> std::result::Result<(), ApplyError> {
        self.put(name, job, patch, check, false)
    }

    /// Take a job's changes out of the folder again, keeping later ones.
    pub fn undo(&self, name: &str, job: &str, patch: &[u8]) -> std::result::Result<(), ApplyError> {
        self.put(name, job, patch, false, true)
    }

    fn put(&self, name: &str, job: &str, patch: &[u8], check: bool, undo: bool) -> std::result::Result<(), ApplyError> {
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let e = self.entry(name)?;
        if !check && e.applied.contains_key(job) != undo {
            let what = if undo { "these changes are not in the workspace" } else { "these changes are already in the workspace" };
            return Err(ApplyError::Conflict(what.into()));
        }
        if !e.path.join(MARKER).is_file() {
            return Err(anyhow::anyhow!("the workspace's folder {} is gone from the main computer", e.path.display()).into());
        }
        let git = |args: &[&str]| {
            let mut a = vec!["apply", "--whitespace=nowarn"];
            a.extend(undo.then_some("-R"));
            a.extend(args);
            self.git(&e, &a, Some(patch))
        };
        if git(&["--check"]).is_ok() {
            if !check {
                git(&[])?;
            }
        } else {
            // The files moved on: merge, first on the snapshot only, so a
            // conflict never reaches the folder.
            let now = self.snapshot(&e)?;
            let merged = git(&["--3way", "--cached"]);
            self.git(&e, &["read-tree", &now], None)?;
            let _ = self.git(&e, &["update-index", "-q", "--refresh"], None);
            if let Err(why) = merged {
                let why = format!("{why:#}");
                let files: Vec<&str> = why.lines().filter(|l| l.contains("conflict") || l.contains("does not")).take(8).collect();
                let when = if undo { "since these changes went in" } else { "since this job started" };
                return Err(ApplyError::Conflict(format!("the same lines changed in the workspace {when}: {}", files.join("; "))));
            }
            if !check {
                git(&["--3way"])?;
            }
        }
        if !check {
            self.change(name, |e| {
                e.notes.remove(job);
                if undo {
                    e.applied.remove(job);
                    e.notes.insert(job.to_string(), Note { text: "undone".into(), closed: true, combining: None });
                    return;
                }
                e.applied.insert(job.to_string(), mito_proto::now_ms());
                while e.applied.len() > 1000 {
                    let oldest = e.applied.iter().min_by_key(|(_, t)| **t).map(|(j, _)| j.clone()).unwrap_or_default();
                    e.applied.remove(&oldest);
                }
                while e.notes.len() > 1000 {
                    e.notes.pop_first();
                }
            })?;
        }
        Ok(())
    }
}

/// The projects in a workspace: folders at the top with a repository or a
/// project file. Empty when the workspace is one project itself.
fn projects(root: &Path) -> Vec<String> {
    const SIGNS: [&str; 8] = [".git", "package.json", "Cargo.toml", "pyproject.toml", "go.mod", "pom.xml", "build.gradle", "pubspec.yaml"];
    if SIGNS.iter().any(|s| root.join(s).exists()) {
        return vec![];
    }
    let mut v: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| SIGNS.iter().any(|s| d.path().join(s).exists()))
        .filter_map(|d| d.file_name().into_string().ok())
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let mut c = command(dir);
        c.args(["-c", "user.name=t", "-c", "user.email=t@t.invalid", "-c", "core.autocrlf=false"]).args(args);
        text(run(c, None).unwrap())
    }

    /// Two repositories and a loose file in one folder, opened as a workspace.
    fn made() -> (Tmp, PathBuf, Workspaces) {
        let t = Tmp(std::env::temp_dir().join(format!("mito-wsp-{}", mito_proto::new_id())));
        let root = t.0.join("folder");
        for p in ["web", "api"] {
            std::fs::create_dir_all(root.join(p).join("src")).unwrap();
            sh(&root.join(p), &["init", "--quiet", "."]);
            std::fs::write(root.join(p).join("src/a.txt"), "one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\n").unwrap();
            std::fs::write(root.join(p).join(".gitignore"), "dist/\n").unwrap();
            std::fs::write(root.join(p).join(".gitattributes"), "* text=auto\n").unwrap();
            sh(&root.join(p), &["add", "."]);
            sh(&root.join(p), &["commit", "--quiet", "-m", "first"]);
        }
        std::fs::write(root.join(MARKER), "---\nworkspace: shop\n---\n# Shop\n").unwrap();
        let w = Workspaces::open(Some(&t.0.join("data/mito.db")));
        assert_eq!(w.add(root.to_str().unwrap(), false).unwrap(), "shop");
        (t, root, w)
    }

    fn files_in(w: &Workspaces, commit: &str) -> Vec<String> {
        let e = w.entry("shop").unwrap();
        text(w.git(&e, &["ls-tree", "-r", "--name-only", commit], None).unwrap()).lines().map(str::to_string).collect()
    }

    #[test]
    fn a_snapshot_is_the_folder_as_it_is_without_what_is_ignored_or_secret() {
        let (_t, root, w) = made();
        std::fs::write(root.join("web/src/new.txt"), "not committed").unwrap();
        std::fs::write(root.join("notes.md"), "loose").unwrap();
        let big: String = (0..20_000u64).map(|i| format!("{:x}\n", i.wrapping_mul(0x9E37_79B9_7F4A_7C15))).collect();
        std::fs::write(root.join("big.txt"), big).unwrap();
        std::fs::write(root.join("web/.env"), "KEY=1").unwrap();
        std::fs::write(root.join("web/.env.example"), "KEY=").unwrap();
        for junk in ["web/dist", "api/node_modules/x", "node_modules/y"] {
            std::fs::create_dir_all(root.join(junk)).unwrap();
            std::fs::write(root.join(junk).join("j.js"), "j").unwrap();
        }
        std::fs::remove_file(root.join("api/src/a.txt")).unwrap();
        let (commit, bundle) = w.bundle("shop", None).unwrap();
        assert!(bundle.is_some());
        assert_eq!(
            files_in(&w, &commit),
            ["MITO.md", "api/.gitattributes", "api/.gitignore", "big.txt", "notes.md", "web/.env.example", "web/.gitattributes", "web/.gitignore", "web/src/a.txt", "web/src/new.txt"]
        );
        // The projects' own repositories weren't touched.
        assert_eq!(sh(&root.join("web"), &["status", "--porcelain"]), "?? .env\n?? .env.example\n?? src/new.txt");
        assert_eq!(w.list()[0].projects, ["api", "web"]);

        // Nothing new: nothing to send. One change: only that is sent.
        assert_eq!(w.bundle("shop", Some(&commit)).unwrap(), (commit.clone(), None));
        std::fs::write(root.join("notes.md"), "loose, edited").unwrap();
        let (next, delta) = w.bundle("shop", Some(&commit)).unwrap();
        assert_ne!(next, commit);
        assert!(delta.unwrap().len() * 50 < bundle.unwrap().len());
        // A snapshot we don't know gets everything.
        assert!(w.bundle("shop", Some(&"a".repeat(40))).unwrap().1.is_some());
    }

    /// The patch a device would send for editing web/src/a.txt.
    fn patch(w: &Workspaces, root: &Path, from: &str, to: &str) -> Vec<u8> {
        let e = w.entry("shop").unwrap();
        let base = w.snapshot(&e).unwrap();
        let f = root.join("web/src/a.txt");
        let before = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, before.replace(from, to)).unwrap();
        let after = w.snapshot(&e).unwrap();
        std::fs::write(&f, before).unwrap();
        w.git(&e, &["diff", "--binary", "--full-index", &base, &after], None).unwrap()
    }

    #[test]
    fn two_devices_changes_both_land_and_a_real_conflict_changes_nothing() {
        let (_t, root, w) = made();
        let f = root.join("web/src/a.txt");
        let (a, b, c) = (patch(&w, &root, "one", "ONE"), patch(&w, &root, "six", "SIX"), patch(&w, &root, "one", "uno"));
        w.apply("shop", "j1", &a, true).unwrap();
        assert!(std::fs::read_to_string(&f).unwrap().starts_with("one"), "a check changes nothing");
        w.apply("shop", "j1", &a, false).unwrap();
        w.apply("shop", "j2", &b, false).unwrap();
        // Both are in, and the file keeps its Windows line endings.
        let both = "ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\nSIX\r\n";
        assert_eq!(std::fs::read_to_string(&f).unwrap(), both);
        assert!(matches!(w.apply("shop", "j3", &c, false), Err(ApplyError::Conflict(_))));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), both);
        assert_eq!(w.applied("shop").into_keys().collect::<Vec<_>>(), ["j1", "j2"]);

        // The first is taken out again; the second stays.
        w.undo("shop", "j1", &a).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nSIX\r\n");
        assert!(w.undo("shop", "j1", &a).is_err(), "only once");
        assert_eq!(w.notes("shop")["j1"].text, "undone");
        w.apply("shop", "j1", &a, false).unwrap();
        assert!(w.notes("shop").is_empty() && w.apply("shop", "j1", &a, false).is_err());
        // Something was built on top of it: undoing would break that.
        std::fs::write(&f, both.replace("ONE", "ONE!")).unwrap();
        assert!(matches!(w.undo("shop", "j1", &a), Err(ApplyError::Conflict(_))));
        std::fs::write(&f, both).unwrap();
        // Still known after a restart.
        assert_eq!(Workspaces::open(Some(&w.dir.parent().unwrap().join("mito.db"))).applied("shop").len(), 2);
    }

    #[test]
    fn a_patch_cannot_leave_the_folder_or_reach_a_projects_git() {
        let (t, _root, w) = made();
        for bad in ["../out.txt", "web/.git/hooks/pre-commit"] {
            let p = format!("diff --git a/{bad} b/{bad}\nnew file mode 100755\n--- /dev/null\n+++ b/{bad}\n@@ -0,0 +1 @@\n+x\n");
            assert!(w.apply("shop", "j", p.as_bytes(), false).is_err(), "{bad}");
        }
        assert!(!t.0.join("out.txt").exists() && !t.0.join("folder/web/.git/hooks/pre-commit").exists());
    }

    #[test]
    fn a_folder_needs_its_marker_and_a_name_of_its_own() {
        let (t, _root, w) = made();
        let other = t.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(w.add(other.to_str().unwrap(), false).unwrap_err().to_string().contains("no MITO.md"));
        std::fs::write(other.join(MARKER), "---\nworkspace: shop\n---\n").unwrap();
        assert!(w.add(other.to_str().unwrap(), false).unwrap_err().to_string().contains("already"));
        let third = t.0.join("Third One");
        std::fs::create_dir_all(&third).unwrap();
        assert_eq!(w.add(third.to_str().unwrap(), true).unwrap(), "third-one");
        assert_eq!(marker_name("# just notes"), None);
        assert_eq!(marker_name("---\nworkspace: ../x\n---\n"), None);
        w.remove("shop").unwrap();
        assert!(!w.exists("shop") && t.0.join("folder/MITO.md").exists());
    }
}
