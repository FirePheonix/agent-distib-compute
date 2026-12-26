//! Workspaces that take changes by themselves ("auto-apply").
//!
//! When a job in one succeeds, its changes go straight into the folder. If the
//! same lines changed there in the meantime, an agent's job is given to an
//! agent of the same kind once more, with the folder as it is now and the
//! changes that no longer fit, and what it makes of them goes in instead. A
//! second clash waits for the user, so this never goes round in circles.

use anyhow::Result;
use mito_proto::{Job, JobKind, JobSpec, JobState, WorkspaceSpec, now_ms};
use tracing::{info, warn};

use super::Coordinator;
use crate::workspaces::{ApplyError, Note};

/// A patch longer than this isn't put in a prompt (Windows allows a command
/// 32,000 characters); the agent then does the task again.
const PATCH_IN_PROMPT: usize = 16_000;
/// How long after a job ended its changes may still be on their way.
const LATE_MS: i64 = 15_000;

/// The patch as bytes, ready for `git apply`.
pub fn patch_bytes(ch: &mito_proto::JobChanges) -> Result<Vec<u8>> {
    use base64::Engine;
    Ok(match ch.base64 {
        true => base64::engine::general_purpose::STANDARD.decode(&ch.patch)?,
        false => ch.patch.clone().into_bytes(),
    })
}

/// The job that puts `job`'s changes on top of what the folder has now.
fn combining(job: &Job, patch: &[u8]) -> Option<JobSpec> {
    let JobKind::Agent { agent, prompt, args } = &job.spec.kind else { return None };
    let patch = std::str::from_utf8(patch).ok().filter(|p| p.len() <= PATCH_IN_PROMPT && p.len() + prompt.len() <= PATCH_IN_PROMPT * 3 / 2);
    let how = match patch {
        Some(p) => format!(
            "These are the changes that no longer fit. Make them again in the files as they are now, so that both they and what is there now keep working:\n\n```diff\n{p}\n```"
        ),
        None => "Do the task again in the files as they are now, and keep what is there working.".to_string(),
    };
    let prompt = format!(
        "Another agent did the task below, but the same lines of the workspace were changed by someone else before its work came in. Combine the two by editing the files. Change nothing else.\n\n{how}\n\nThe task was:\n\n{prompt}"
    );
    Some(JobSpec {
        name: Some(format!("Combine with newer changes: {}", job.spec.name.clone().unwrap_or_else(|| job.spec.kind.summary()))),
        kind: JobKind::Agent { agent: agent.clone(), prompt, args: args.clone() },
        parent: Some(job.id.clone()),
        workspace: job.spec.workspace.clone(),
        continues: None,
        resume_session: None,
        pty: None,
        ..job.spec.clone()
    })
}

impl Coordinator {
    /// Take in what finished since the last time. Runs git: not for the
    /// server's own threads.
    pub fn land_changes(&self) {
        for name in self.workspaces.names() {
            self.settle_combined(&name);
            let Some(since) = self.workspaces.auto_since(&name) else { continue };
            let notes = self.workspaces.notes(&name);
            let mut todo = self.workspace_changes(&name);
            todo.retain(|c| c.applied_ms.is_none() && !notes.contains_key(&c.job_id) && c.finished_ms.is_some_and(|t| t >= since));
            // The order they finished in.
            for c in todo.iter().rev() {
                let Some(job) = self.job(&c.job_id).filter(|j| j.state == JobState::Succeeded) else { continue };
                if let Err(e) = self.land(&name, &job) {
                    warn!(job = %job.id, workspace = %name, "changes not applied: {e:#}");
                    self.workspaces.note(&name, &job.id, Some(Note::problem(format!("{e:#}"))));
                }
            }
        }
    }

    fn land(&self, name: &str, job: &Job) -> Result<()> {
        let Some(ch) = self.changes(&job.id)? else { return Ok(()) };
        if ch.summary.too_large {
            anyhow::bail!("the patch was too large to keep");
        }
        let patch = patch_bytes(&ch)?;
        match self.workspaces.apply(name, &job.id, &patch, false) {
            Ok(()) => info!(job = %job.id, workspace = %name, "changes applied"),
            Err(ApplyError::Other(e)) => return Err(e),
            Err(ApplyError::Conflict(why)) => {
                // Not for what was itself a try at combining.
                let was_one = self.workspaces.notes(name).values().any(|n| n.combining.as_ref() == Some(&job.id));
                let Some(spec) = combining(job, &patch).filter(|_| !was_one) else { anyhow::bail!(why) };
                let new = self.submit(spec)?;
                info!(job = %job.id, by = %new.id, workspace = %name, "changes clash; an agent combines them");
                self.workspaces.note(name, &job.id, Some(Note { text: format!("being combined with newer changes in job {}", new.id), closed: true, combining: Some(new.id) }));
            }
        }
        Ok(())
    }

    /// Say how the jobs that were combining changes ended.
    fn settle_combined(&self, name: &str) {
        for (job, note) in self.workspaces.notes(name) {
            let Some(by) = &note.combining else { continue };
            let new = self.job(by);
            let landed = self.workspaces.applied(name).contains_key(by);
            let open = new.as_ref().is_some_and(|j| {
                !j.state.is_terminal()
                    || j.state == JobState::Succeeded && j.changes.as_ref().is_some_and(|c| !c.is_empty()) && !self.workspaces.notes(name).contains_key(by)
                    || j.changes.is_none() && j.finished_ms.is_some_and(|t| now_ms() - t < LATE_MS)
            });
            let note = if landed {
                Note { text: format!("went in combined with newer changes, by job {by}"), closed: true, combining: None }
            } else if open {
                continue;
            } else {
                Note::problem(format!("the same lines changed in the workspace, and job {by} could not combine them"))
            };
            self.workspaces.note(name, &job, Some(note));
        }
    }

    /// The workspace a job ran in and its patch, or why there is none.
    pub fn workspace_patch(&self, job: &Job) -> std::result::Result<(String, mito_proto::JobChanges, Vec<u8>), String> {
        let name = WorkspaceSpec::name(&job.spec.workspace).ok_or("this job didn't run in a workspace; bring its changes back with `mito apply` in the repository")?.to_string();
        let ch = self.changes(&job.id).map_err(|e| e.to_string())?.ok_or("there is no change record for this job")?;
        if ch.summary.too_large {
            return Err("the patch was too large to keep; the files stay with the job on its device for a day".into());
        }
        if ch.summary.is_empty() {
            return Err("this job changed no files".into());
        }
        let patch = patch_bytes(&ch).map_err(|e| e.to_string())?;
        Ok((name, ch, patch))
    }
}
