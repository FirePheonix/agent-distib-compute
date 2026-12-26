//! Placement: which device should run a job.
//!
//! Memory is never pooled. Each job reserves `resources.mem_mb` on exactly one
//! device, and the scheduler spreads jobs so every device keeps the most
//! headroom ("worst fit"): a new agent lands on whichever machine has the most
//! RAM left after placing it, so no single laptop or phone gets squeezed while
//! others idle.
//!
//! A device's room is the smaller of two views:
//! * **committed** — usable RAM (total minus the device's own reserve) minus
//!   every reservation already placed there. Conservative: assumes each job
//!   uses all it asked for.
//! * **live** — what the OS reports as available right now, minus a small floor,
//!   minus reservations of jobs placed in the last few seconds whose memory may
//!   not show up yet. This catches memory used by things Mitochondria does not run
//!   (a browser on the laptop, apps on the phone).
//!
//! The owner's sharing limits ([`mito_proto::Share`]) cap both: a device that
//! shares 6 GB never has more than 6 GB of reservations, whatever is free.
//! Choosing an amount also replaces the device's reserve with a small floor
//! ([`mito_proto::Share::kept_mb`]): the owner decided what to give.
//! CPU reservations are capped the same way, and a job that states the disk
//! it needs only goes where that much is free and shared.

use mito_proto::{DeviceId, DeviceInfo, JobSpec, Platform, Resources};

/// Jobs placed this recently may not show in a device's telemetry yet.
pub const RAMP_MS: i64 = 15_000;

/// Disk always left free on a device, whatever its sharing limit says.
pub const DISK_FLOOR_MB: u64 = 1024;

pub struct ActiveJob {
    pub mem_mb: u64,
    pub cpu: f32,
    pub disk_mb: u64,
    pub placed_ms: i64,
}

pub struct Candidate<'a> {
    pub info: &'a DeviceInfo,
    pub resources: &'a Resources,
    pub online: bool,
    pub draining: bool,
    pub active: Vec<ActiveJob>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capacity {
    pub schedulable_mb: u64,
    pub committed_mb: u64,
    pub committed_cpu: f32,
    pub running: u32,
    /// Memory Mitochondria may ever use here: RAM above the reserve, within the share.
    pub usable_mb: u64,
    /// CPU cores Mitochondria may reserve here.
    pub cpus: f32,
    /// Disk that can still be promised to jobs; `None` if the device does
    /// not report its disk.
    pub schedulable_disk_mb: Option<u64>,
}

pub fn capacity(c: &Candidate, now_ms: i64) -> Capacity {
    let share = &c.resources.share;
    let reserve = share.kept_mb(c.info.reserve_mb);
    let usable_mb = c.resources.mem_total_mb.saturating_sub(reserve).min(share.mem_mb.unwrap_or(u64::MAX));
    let committed_mb: u64 = c.active.iter().map(|j| j.mem_mb).sum();
    let committed_cpu: f32 = c.active.iter().map(|j| j.cpu).sum();
    let committed_disk: u64 = c.active.iter().map(|j| j.disk_mb).sum();
    let ramping: u64 = c.active.iter().filter(|j| now_ms - j.placed_ms < RAMP_MS).map(|j| j.mem_mb).sum();
    let by_commit = usable_mb.saturating_sub(committed_mb);
    // The reserve is the owner's share of the whole machine, and what they are
    // running is already missing from the free memory: taking all of it off
    // again left a busy 16 GB laptop with 0 MB for jobs, for good. A floor is enough.
    let by_live = c.resources.mem_available_mb.saturating_sub(reserve.min(mito_proto::SHARE_FLOOR_MB)).saturating_sub(ramping);
    let cpus = (c.resources.cpu_cores.max(1) as f32).min(share.cpus.unwrap_or(f32::MAX)).max(0.0);
    let schedulable_disk_mb = (c.resources.disk_total_mb > 0).then(|| {
        let free = c.resources.disk_available_mb.saturating_sub(DISK_FLOOR_MB).saturating_sub(committed_disk);
        match share.disk_mb {
            Some(limit) => free.min(limit.saturating_sub(share.disk_used_mb.max(committed_disk))),
            None => free,
        }
    });
    Capacity {
        schedulable_mb: by_commit.min(by_live),
        committed_mb,
        committed_cpu,
        running: c.active.len() as u32,
        usable_mb,
        cpus,
        schedulable_disk_mb,
    }
}

/// Agents and repository work (clone, install, build) need a real Linux: a
/// phone takes them once its Linux box is installed (agents and git live
/// there), or when the job asks for the phone by name, by platform, or
/// through the box.
fn heavy_for_a_phone(spec: &JobSpec, info: &DeviceInfo) -> bool {
    if info.backends.contains(&mito_proto::BackendKind::LinuxBox) {
        return false;
    }
    let asked = spec.placement.device.is_some()
        || spec.placement.platform == Some(Platform::Android)
        || spec.backend == mito_proto::BackendKind::LinuxBox;
    let heavy = spec.required_agent().is_some() || matches!(spec.workspace, mito_proto::WorkspaceSpec::Git { .. });
    heavy && !asked
}

/// Can this device run the job at all (ignoring current load)?
pub fn eligible(spec: &JobSpec, info: &DeviceInfo) -> Result<(), String> {
    if let Some(want) = &spec.placement.device
        && !want.eq_ignore_ascii_case(&info.device_id) && !want.eq_ignore_ascii_case(&info.name) {
            return Err("not the requested device".into());
        }
    if let Some(p) = spec.placement.platform
        && p != info.platform {
            return Err(format!("needs platform {}", p.as_str()));
        }
    if info.platform == Platform::Android && heavy_for_a_phone(spec, info) {
        return Err("coding agents and repository builds need the phone's Linux box (install it under This phone)".into());
    }
    if spec.workspace.name().is_some() && !info.workspaces {
        return Err("needs a newer Mitochondria to work in a workspace (update it there)".into());
    }
    for need in &spec.placement.needs {
        if !info.toolchains.iter().any(|t| t.name.eq_ignore_ascii_case(need)) {
            return Err(format!("needs {}", need.to_ascii_lowercase()));
        }
    }
    for tag in &spec.placement.tags {
        if !info.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            return Err(format!("needs tag {tag}"));
        }
    }
    if !info.backends.contains(&spec.backend) {
        return Err(match spec.backend {
            mito_proto::BackendKind::LinuxBox => "no Linux box installed (turn it on under This phone)".to_string(),
            b => format!("no {b:?} backend").to_lowercase(),
        });
    }
    if let Some(agent) = spec.required_agent()
        && !info.agents.iter().any(|a| a.kind.eq_ignore_ascii_case(agent)) {
            return Err(format!("{agent} is not installed"));
        }
    Ok(())
}

/// Pick a device for `spec`, or explain why it has to wait.
///
/// `avoid` skips one device (one that just rejected this job).
/// The agent the job runs is signed in on the device, or the device can't
/// tell (it reports nothing). A job sent to a signed-out device would only
/// fail on the login prompt, so naming the device doesn't override this.
pub fn signed_in(spec: &JobSpec, r: &Resources) -> Result<(), String> {
    match spec.required_agent() {
        Some(agent) if r.signed_out.iter().any(|k| k.eq_ignore_ascii_case(agent)) => {
            Err(format!("{agent} isn't signed in on this device; sign it in from Devices"))
        }
        _ => Ok(()),
    }
}

/// `eligible`, then `signed_in`: whether this device can take the job at all.
fn fits(spec: &JobSpec, c: &Candidate) -> Result<(), String> {
    eligible(spec, c.info).and_then(|_| signed_in(spec, c.resources))
}

pub fn place(spec: &JobSpec, candidates: &[Candidate], now_ms: i64, avoid: Option<&str>) -> Result<DeviceId, String> {
    if !candidates.iter().any(|c| c.online) {
        return Err("no devices online".into());
    }
    let need_mem = spec.resources.mem_mb;
    let need_disk = spec.resources.disk_mb;
    let mut best: Option<(&Candidate, Capacity)> = None;
    let mut matched = 0;
    let mut largest_usable = 0u64;
    let mut busy_reason: Option<String> = None;
    // The roomiest device that is otherwise able to take the job.
    let mut short_on_memory: Option<(u64, &str)> = None;
    // The memory limit its owner set is what keeps a device from fitting the job.
    let mut limited_by_share = false;

    for c in candidates.iter().filter(|c| c.online) {
        if fits(spec, c).is_err() {
            continue;
        }
        matched += 1;
        // Size it before skipping the avoided device, so a job whose only
        // eligible device just rejected it is told that device's real size.
        let cap = capacity(c, now_ms);
        largest_usable = largest_usable.max(cap.usable_mb);
        let share_binds = c.resources.share.mem_mb.is_some_and(|m| m < c.resources.mem_total_mb.saturating_sub(c.resources.share.kept_mb(c.info.reserve_mb)));
        if avoid == Some(c.info.device_id.as_str()) {
            busy_reason.get_or_insert_with(|| format!("{} just turned it down", c.info.name));
            continue;
        }
        if c.draining {
            busy_reason.get_or_insert_with(|| format!("{} is draining", c.info.name));
            continue;
        }
        if !c.resources.accepting {
            let why = c.resources.not_accepting_reason.clone().unwrap_or_else(|| "paused".into());
            busy_reason.get_or_insert_with(|| format!("{} is not accepting work ({why})", c.info.name));
            continue;
        }
        if cap.running >= c.info.max_concurrent_jobs {
            busy_reason.get_or_insert_with(|| format!("{} is at its job limit", c.info.name));
            continue;
        }
        let cores = cap.cpus;
        let need_cpu = spec.resources.cpu.min(cores.max(0.1));
        if cap.committed_cpu + need_cpu > cores + 0.01 {
            busy_reason.get_or_insert_with(|| format!("{} has no free CPU", c.info.name));
            continue;
        }
        if need_disk > 0
            && let Some(disk) = cap.schedulable_disk_mb
            && disk < need_disk
        {
            busy_reason.get_or_insert_with(|| format!("{} has {disk} MB of shared disk left, needs {need_disk} MB", c.info.name));
            continue;
        }
        if cap.schedulable_mb < need_mem {
            limited_by_share |= share_binds;
            if short_on_memory.is_none_or(|(m, _)| cap.schedulable_mb > m) {
                short_on_memory = Some((cap.schedulable_mb, c.info.name.as_str()));
            }
            continue;
        }
        let better = match &best {
            None => true,
            Some((b, bcap)) => {
                let (a_left, b_left) = (cap.schedulable_mb - need_mem, bcap.schedulable_mb - need_mem);
                // Worst fit: keep the most headroom everywhere. Near-ties go to
                // the less busy CPU, then the device running fewer jobs.
                let close = a_left.abs_diff(b_left) <= 128;
                if !close {
                    a_left > b_left
                } else if (c.resources.cpu_usage - b.resources.cpu_usage).abs() > 10.0 {
                    c.resources.cpu_usage < b.resources.cpu_usage
                } else {
                    cap.running < bcap.running
                }
            }
        };
        if better {
            best = Some((c, cap));
        }
    }

    if let Some((c, _)) = best {
        return Ok(c.info.device_id.clone());
    }
    if matched == 0 {
        let why = candidates
            .iter()
            .filter(|c| c.online)
            .filter_map(|c| fits(spec, c).err().map(|e| format!("{}: {e}", c.info.name)))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("no online device fits the placement ({why})"));
    }
    if largest_usable < need_mem {
        return Err(format!("needs {need_mem} MB but the largest device has {largest_usable} MB usable"));
    }
    if let Some((free, name)) = short_on_memory {
        let why = if limited_by_share { "; over the memory limit set for it, so new work waits" } else { "" };
        return Err(format!("waiting for {need_mem} MB of free memory (most room: {free} MB on {name}{why})"));
    }
    if let Some(r) = busy_reason {
        return Err(r);
    }
    Err(format!("waiting for {need_mem} MB of free memory"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mito_proto::{AgentInfo, BackendKind, Battery, JobKind, Platform};

    fn info(id: &str, platform: Platform) -> DeviceInfo {
        DeviceInfo {
            device_id: id.into(),
            name: id.into(),
            platform,
            os_version: String::new(),
            arch: "x86_64".into(),
            hostname: id.into(),
            backends: vec![BackendKind::Process],
            agents: vec![],
            tags: vec![],
            max_concurrent_jobs: 8,
            reserve_mb: 512,
            worker_version: "0".into(),
            remote_share: true,
            can_standby: false,
            toolchains: vec![],
            workspaces: false,
        }
    }

    fn res(total: u64, avail: u64) -> Resources {
        Resources { cpu_cores: 8, mem_total_mb: total, mem_available_mb: avail, accepting: true, ..Default::default() }
    }

    fn spec(mem: u64) -> JobSpec {
        let mut s = JobSpec::shell("x");
        s.resources.mem_mb = mem;
        s
    }

    fn claude_job() -> JobSpec {
        mito_proto::AgentRequest {
            agent: "claude".into(),
            prompt: "fix it".into(),
            args: vec![],
            device: None,
            repo: None,
            mem_mb: None,
            timeout_secs: None,
            env: Default::default(),
            unset_env: vec![],
        }
        .into_spec()
    }

    fn phone_with_claude() -> DeviceInfo {
        let mut p = info("phone", Platform::Android);
        p.agents.push(AgentInfo { kind: "claude".into(), path: String::new() });
        p
    }

    fn with_claude(id: &str) -> DeviceInfo {
        let mut d = info(id, Platform::Linux);
        d.agents.push(AgentInfo { kind: "claude".into(), path: String::new() });
        d
    }

    fn signed_out_res() -> Resources {
        Resources { signed_out: vec!["claude".into()], ..res(8192, 8000) }
    }

    fn cand<'a>(i: &'a DeviceInfo, r: &'a Resources) -> Candidate<'a> {
        Candidate { info: i, resources: r, online: true, draining: false, active: vec![] }
    }

    #[test]
    fn a_laptop_in_use_still_takes_a_job_that_fits_its_free_memory() {
        // DESKTOP-O90DPE1 as it reported itself: 15.7 GB, 1.7 GB free. A scheduled
        // 64 MB command waited in the queue for the free memory to pass 2 GB.
        let mut laptop = info("laptop", Platform::Windows);
        laptop.reserve_mb = 2010;
        let r = res(16_080, 1_741);
        assert_eq!(capacity(&cand(&laptop, &r), 0).schedulable_mb, 1_741 - 768);
        assert!(place(&spec(64), &[cand(&laptop, &r)], 0, None).is_ok());
        // Not to the last megabyte, and never more than its reserve allows in all.
        assert!(place(&spec(1_200), &[cand(&laptop, &r)], 0, None).is_err());
        assert_eq!(capacity(&cand(&laptop, &res(16_080, 16_000)), 0).schedulable_mb, 16_080 - 2010);
    }

    #[test]
    fn a_phone_gives_the_memory_its_owner_chose() {
        // CPH2737 as it reported itself: 7.3 GB, 2.8 GB free, a third kept back.
        let mut phone = info("phone", Platform::Android);
        phone.reserve_mb = 2491;
        let mut r = res(7474, 2836);
        assert_eq!(capacity(&cand(&phone, &r), 0).schedulable_mb, 2836 - mito_proto::SHARE_FLOOR_MB);
        r.share.mem_mb = Some(2048);
        assert_eq!(capacity(&cand(&phone, &r), 0).schedulable_mb, 2048);
        r.mem_available_mb = 1500;
        assert_eq!(capacity(&cand(&phone, &r), 0).schedulable_mb, 1500 - mito_proto::SHARE_FLOOR_MB);
    }

    #[test]
    fn skips_a_device_where_claude_is_signed_out() {
        assert_eq!(signed_in(&claude_job(), &signed_out_res()).unwrap_err(), "claude isn't signed in on this device; sign it in from Devices");
        let (a, b) = (with_claude("a"), with_claude("b"));
        let (ra, rb) = (signed_out_res(), res(4096, 3000));
        assert_eq!(place(&claude_job(), &[cand(&a, &ra), cand(&b, &rb)], 0, None).unwrap(), "b");
        let err = place(&claude_job(), &[cand(&a, &ra)], 0, None).unwrap_err();
        assert!(err.contains("a: claude isn't signed in"), "{err}");
    }

    #[test]
    fn a_named_device_is_still_skipped() {
        let mut job = claude_job();
        job.placement.device = Some("a".into());
        assert!(signed_in(&job, &signed_out_res()).is_err());
    }

    #[test]
    fn shell_jobs_ignore_sign_in() {
        assert!(signed_in(&spec(256), &signed_out_res()).is_ok());
    }

    #[test]
    fn unknown_means_go() {
        assert!(signed_in(&claude_job(), &res(8192, 8000)).is_ok());
    }

    #[test]
    fn needs_a_toolchain() {
        let mut job = spec(256);
        job.placement.needs = vec!["Node".into()];
        let bare = info("bare", Platform::Linux);
        let err = eligible(&job, &bare).unwrap_err();
        assert_eq!(err, "needs node");
        let mut dev = info("dev", Platform::Linux);
        dev.toolchains.push(mito_proto::Toolchain { name: "node".into(), version: "22.12.0".into() });
        assert!(eligible(&job, &dev).is_ok());
    }

    #[test]
    fn a_phone_with_the_box_takes_agents_and_repositories() {
        let mut phone = phone_with_claude();
        phone.backends.push(BackendKind::LinuxBox);
        assert!(eligible(&claude_job(), &phone).is_ok());
        let mut repo = spec(256);
        repo.workspace = mito_proto::WorkspaceSpec::Git { url: "https://example.com/r.git".into(), rev: None };
        assert!(eligible(&repo, &phone).is_ok());
        // Without Claude in it, a claude job still can't go there.
        let mut bare = info("phone", Platform::Android);
        bare.backends.push(BackendKind::LinuxBox);
        assert_eq!(eligible(&claude_job(), &bare).unwrap_err(), "claude is not installed");
    }

    #[test]
    fn phone_skips_agent_jobs() {
        let err = eligible(&claude_job(), &phone_with_claude()).unwrap_err();
        assert!(err.contains("Linux box"), "{err}");
        let mut laptop = info("laptop", Platform::Linux);
        laptop.agents.push(AgentInfo { kind: "claude".into(), path: String::new() });
        assert!(eligible(&claude_job(), &laptop).is_ok());
    }

    #[test]
    fn phone_skips_repo_jobs() {
        let mut job = spec(256);
        job.workspace = mito_proto::WorkspaceSpec::Git { url: "https://example.com/r.git".into(), rev: None };
        let err = eligible(&job, &info("phone", Platform::Android)).unwrap_err();
        assert!(err.contains("Linux box"), "{err}");
    }

    #[test]
    fn phone_runs_agents_when_named() {
        let phone = phone_with_claude();
        let mut by_name = claude_job();
        by_name.placement.device = Some("phone".into());
        assert!(eligible(&by_name, &phone).is_ok());
        let mut by_platform = claude_job();
        by_platform.placement.platform = Some(Platform::Android);
        assert!(eligible(&by_platform, &phone).is_ok());
    }

    #[test]
    fn phone_still_takes_plain_commands() {
        assert!(eligible(&spec(256), &info("phone", Platform::Android)).is_ok());
    }

    #[test]
    fn linux_box_jobs_go_only_to_devices_that_have_one() {
        let plain = info("laptop", Platform::Linux);
        let mut phone = info("phone", Platform::Android);
        let (rp, rl) = (res(8_000, 8_000), res(32_000, 30_000));
        let mut job = spec(256);
        job.backend = BackendKind::LinuxBox;
        fn c<'a>(i: &'a DeviceInfo, r: &'a Resources) -> Candidate<'a> {
            Candidate { info: i, resources: r, online: true, draining: false, active: vec![] }
        }
        // The laptop has far more room, but no box: the job waits and says why.
        let err = place(&job, &[c(&plain, &rl), c(&phone, &rp)], 0, None).unwrap_err();
        assert!(err.contains("no Linux box"), "{err}");
        phone.backends.push(BackendKind::LinuxBox);
        assert_eq!(place(&job, &[c(&plain, &rl), c(&phone, &rp)], 0, None).unwrap(), "phone");
    }

    #[test]
    fn spreads_to_device_with_most_headroom() {
        let (a, b) = (info("a", Platform::Linux), info("b", Platform::Android));
        let (ra, rb) = (res(16_000, 12_000), res(8_000, 6_000));
        let cands = vec![
            Candidate { info: &a, resources: &ra, online: true, draining: false, active: vec![] },
            Candidate { info: &b, resources: &rb, online: true, draining: false, active: vec![] },
        ];
        assert_eq!(place(&spec(1000), &cands, 0, None).unwrap(), "a");
        // Fill "a" with committed reservations: the next job goes to "b".
        let cands = vec![
            Candidate {
                info: &a,
                resources: &ra,
                online: true,
                draining: false,
                active: vec![ActiveJob { mem_mb: 10_000, cpu: 1.0, disk_mb: 0, placed_ms: -100_000 }],
            },
            Candidate { info: &b, resources: &rb, online: true, draining: false, active: vec![] },
        ];
        assert_eq!(place(&spec(1000), &cands, 0, None).unwrap(), "b");
    }

    #[test]
    fn live_memory_and_ramp_are_respected() {
        let a = info("a", Platform::Linux);
        // Plenty of total RAM, but the OS says only 1.5 GB is free right now.
        let r = res(16_000, 1_500);
        let c = Candidate { info: &a, resources: &r, online: true, draining: false, active: vec![] };
        assert_eq!(capacity(&c, 0).schedulable_mb, 988);
        assert!(place(&spec(2000), &[c], 0, None).is_err());

        // A job placed just now is not in telemetry yet: count it anyway.
        let r = res(16_000, 15_000);
        let c = Candidate {
            info: &a,
            resources: &r,
            online: true,
            draining: false,
            active: vec![ActiveJob { mem_mb: 4000, cpu: 1.0, disk_mb: 0, placed_ms: 0 }],
        };
        assert_eq!(capacity(&c, 1_000).schedulable_mb, 15_000 - 512 - 4000);
        assert_eq!(capacity(&c, RAMP_MS + 1).schedulable_mb, 16_000 - 512 - 4000);
    }

    #[test]
    fn constraints_and_reasons() {
        let mut a = info("a", Platform::Linux);
        a.agents.push(AgentInfo { kind: "claude".into(), path: "/bin/claude".into() });
        let phone = info("phone", Platform::Android);
        let (ra, mut rp) = (res(8_000, 8_000), res(8_000, 8_000));
        rp.accepting = false;
        rp.not_accepting_reason = Some("battery 12%".into());
        rp.battery = Some(Battery { percent: 12.0, charging: false });
        let cands = vec![
            Candidate { info: &a, resources: &ra, online: true, draining: false, active: vec![] },
            Candidate { info: &phone, resources: &rp, online: true, draining: false, active: vec![] },
        ];

        let mut s = JobSpec::new(JobKind::Agent { agent: "claude".into(), prompt: "hi".into(), args: vec![] });
        assert_eq!(place(&s, &cands, 0, None).unwrap(), "a");
        s.placement.platform = Some(Platform::Android);
        assert!(place(&s, &cands, 0, None).unwrap_err().contains("claude is not installed"));

        let mut s = spec(100);
        s.placement.device = Some("phone".into());
        assert!(place(&s, &cands, 0, None).unwrap_err().contains("battery 12%"));

        let s = spec(50_000);
        assert!(place(&s, &cands, 0, None).unwrap_err().contains("largest device"));
        assert_eq!(place(&spec(10), &[], 0, None).unwrap_err(), "no devices online");
    }

    #[test]
    fn job_limit_cpu_and_avoid() {
        let mut a = info("a", Platform::Linux);
        a.max_concurrent_jobs = 1;
        let b = info("b", Platform::Linux);
        let r = res(8_000, 8_000);
        let mut rb = res(8_000, 8_000);
        rb.cpu_cores = 2;
        let busy = || vec![ActiveJob { mem_mb: 10, cpu: 1.0, disk_mb: 0, placed_ms: -100_000 }];
        let cands = vec![
            Candidate { info: &a, resources: &r, online: true, draining: false, active: busy() },
            Candidate { info: &b, resources: &rb, online: true, draining: false, active: busy() },
        ];
        let mut s = spec(100);
        s.resources.cpu = 2.0;
        // a is at its job limit; b has 2 cores with 1 committed.
        assert!(place(&s, &cands, 0, None).is_err());
        s.resources.cpu = 1.0;
        assert_eq!(place(&s, &cands, 0, None).unwrap(), "b");
        assert!(place(&s, &cands, 0, Some("b")).is_err());
    }
    #[test]
    fn the_only_device_turning_a_job_down_is_named_not_sized_zero() {
        let a = info("a", Platform::Linux);
        let r = res(8_000, 8_000);
        let cands = vec![Candidate { info: &a, resources: &r, online: true, draining: false, active: vec![] }];
        let err = place(&spec(100), &cands, 0, Some("a")).unwrap_err();
        assert!(err.contains("a just turned it down"), "{err}");
        assert!(!err.contains("0 MB usable"), "{err}");
    }

    #[test]
    fn memory_shortage_is_reported_over_a_paused_device() {
        let (a, phone) = (info("a", Platform::Linux), info("phone", Platform::Android));
        let ra = res(16_000, 1_000);
        let mut rp = res(8_000, 8_000);
        rp.accepting = false;
        let cands = vec![
            Candidate { info: &phone, resources: &rp, online: true, draining: false, active: vec![] },
            Candidate { info: &a, resources: &ra, online: true, draining: false, active: vec![] },
        ];
        let err = place(&spec(2000), &cands, 0, None).unwrap_err();
        assert_eq!(err, "waiting for 2000 MB of free memory (most room: 488 MB on a)");
    }

    #[test]
    fn sharing_limits_cap_memory_cpu_and_disk() {
        let (a, b) = (info("a", Platform::Linux), info("b", Platform::Linux));
        // "a" is the bigger machine, but its owner shares only 2 GB and 2 cores.
        let mut ra = res(32_000, 30_000);
        ra.share.mem_mb = Some(2_000);
        ra.share.cpus = Some(2.0);
        let rb = res(8_000, 7_000);
        let cand = |r: &Resources, i: &DeviceInfo, active: Vec<ActiveJob>| {
            capacity(&Candidate { info: i, resources: r, online: true, draining: false, active }, 0)
        };
        assert_eq!(cand(&ra, &a, vec![]).usable_mb, 2_000);
        assert_eq!(cand(&ra, &a, vec![]).schedulable_mb, 2_000);
        assert_eq!(cand(&ra, &a, vec![]).cpus, 2.0);

        let old = |mem, cpu| ActiveJob { mem_mb: mem, cpu, disk_mb: 0, placed_ms: -100_000 };
        let cands = vec![
            Candidate { info: &a, resources: &ra, online: true, draining: false, active: vec![] },
            Candidate { info: &b, resources: &rb, online: true, draining: false, active: vec![] },
        ];
        // Without the share "a" would win (30 GB free); with it "b" has more headroom.
        assert_eq!(place(&spec(1_000), &cands, 0, None).unwrap(), "b");
        let mut pinned = spec(1_500);
        pinned.placement.device = Some("a".into());
        assert_eq!(place(&pinned, &cands, 0, None).unwrap(), "a");
        pinned.resources.mem_mb = 2_500;
        assert!(place(&pinned, &cands, 0, None).unwrap_err().contains("2000 MB usable"));

        // Two cores shared, both reserved: no room for a third.
        let cands = vec![Candidate { info: &a, resources: &ra, online: true, draining: false, active: vec![old(100, 1.0), old(100, 1.0)] }];
        assert!(place(&spec(100), &cands, 0, None).unwrap_err().contains("no free CPU"));

        // Disk: 50 GB free, 10 GB shared, 9 GB already used by workspaces.
        let mut rd = res(8_000, 8_000);
        rd.disk_total_mb = 100_000;
        rd.disk_available_mb = 50_000;
        rd.share.disk_mb = Some(10_000);
        rd.share.disk_used_mb = 9_000;
        assert_eq!(cand(&rd, &b, vec![]).schedulable_disk_mb, Some(1_000));
        let mut big = spec(100);
        big.resources.disk_mb = 2_000;
        let cands = vec![Candidate { info: &b, resources: &rd, online: true, draining: false, active: vec![] }];
        assert!(place(&big, &cands, 0, None).unwrap_err().contains("shared disk"));
        big.resources.disk_mb = 500;
        assert_eq!(place(&big, &cands, 0, None).unwrap(), "b");
        // A device that does not report disk is not held to disk requests.
        assert_eq!(cand(&res(8_000, 8_000), &b, vec![]).schedulable_disk_mb, None);
    }
}