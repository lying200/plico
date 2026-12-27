//! Log Cherry-pick. Rebased 4aec352 VcsCherryPickManager / CherryPickProcess.
//! Uses upstream's Git-sequencer mode so Git retains the queue across restarts.
mod recovery;
mod selection;
pub use recovery::Recovery;

use crate::{
    auth_request::Requests,
    git::{Cancel, Repository, is_oid},
    operation_events::Event,
    operation_process::{self, Outcome, Progress},
    operation_state::State,
    sequencer_operation::EmptyCommit,
};
use std::{ffi::OsStr, path::PathBuf};

#[derive(Clone, Debug)]
pub struct Prepared {
    /// Oldest selected row first, as VcsCherryPickManager reverses Log selection.
    pub targets: Vec<String>,
    head: String,
    branch: Option<String>,
    pub(crate) directory: PathBuf,
    // None selects the configured default policy. Some([]) disables the suffix.
    protected_refs: Option<Vec<String>>,
}
impl Prepared {
    /// `protected_refs` contains full remote refs selected by the settings policy.
    /// As in upstream sequencer mode, -x applies only if every commit is published.
    pub fn read(
        repo: &Repository,
        newest_first: &[String],
        protected_refs: &[String],
        token: &Cancel,
    ) -> Result<Self, String> {
        let mut prepared = Self::read_default(repo, newest_first, token)?;
        prepared.protected_refs = Some(protected_refs.to_vec());
        Ok(prepared)
    }

    pub fn read_default(
        repo: &Repository,
        newest_first: &[String],
        token: &Cancel,
    ) -> Result<Self, String> {
        let (directory, head, branch, _) = repo.worktree_head(token)?;
        selection::validate_targets(repo, newest_first, token)?;
        let prepared = Self {
            targets: newest_first.iter().rev().cloned().collect(),
            head,
            branch,
            directory,
            protected_refs: None,
        };
        prepared.validate(repo, token)?;
        Ok(prepared)
    }
    pub(crate) fn validate(&self, repo: &Repository, token: &Cancel) -> Result<(), String> {
        let (directory, head, branch, _) = repo.worktree_head(token)?;
        if directory != self.directory || head != self.head || branch != self.branch {
            return Err("Repository changed; review the cherry-pick again".into());
        }
        let state = repo.operation_state_at(&directory, branch.is_none(), token)?;
        if state.in_progress() || !state.conflicts.is_empty() {
            return Err("Finish the current Git operation before cherry-picking".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Success,
    Conflicts,
    Empty,
    UntrackedFiles,
    LocalChanges,
    Cancelled,
    Failed,
}
pub struct Report {
    pub command: Result<Outcome, String>,
    pub state: Result<State, String>,
    pub empty: Option<EmptyCommit>,
    pub status: Status,
    pub retry: Option<Prepared>,
    pub recovery: Option<Recovery>,
}
/// Does not stage local files, automatically stash, or discard a failed queue.
/// The caller refreshes even on cancellation and offers existing sequencer recovery.
pub fn execute(
    repo: &Repository,
    prepared: &Prepared,
    editor: &OsStr,
    requests: Option<&Requests>,
    token: &Cancel,
    progress: &Progress,
) -> Result<Report, String> {
    let _guard = repo.operation_guard(token)?;
    execute_locked(repo, prepared, editor, requests, token, progress)
}
pub(crate) fn execute_under_guard(
    repo: &Repository,
    prepared: &Prepared,
    guard: &crate::operation_queue::Guard,
    editor: &OsStr,
    requests: Option<&Requests>,
    token: &Cancel,
    progress: &Progress,
) -> Result<Report, String> {
    if !guard.owns(&repo.operation_key(token)?) {
        return Err("Cherry-pick does not own this repository".into());
    }
    execute_locked(repo, prepared, editor, requests, token, progress)
}
fn execute_locked(
    repo: &Repository,
    prepared: &Prepared,
    editor: &OsStr,
    requests: Option<&Requests>,
    token: &Cancel,
    progress: &Progress,
) -> Result<Report, String> {
    // Resolve publication against current remote tips under the same guard
    // as the write, including when resuming work in another root.
    let add_source = prepared.all_published(repo, token)?;
    prepared.validate(repo, token)?;
    if editor.is_empty() {
        return Err("Commit editor is unavailable".into());
    }
    let server = requests
        .map(|r| crate::askpass::Server::start(r.clone()))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut command = repo.operation_command();
    command.arg("cherry-pick");
    if add_source {
        command.arg("-x");
    }
    command.env("GIT_EDITOR", editor);
    if let Some(server) = &server {
        server.configure(&mut command);
    }
    // Keep one ordered sequencer queue, even when its full object IDs would
    // overflow the Windows command line. No splitting or partial retries.
    let command = if prepared.targets.len() > 128 {
        command.arg("--stdin");
        operation_process::run_with_input(
            &mut command,
            token,
            progress,
            None,
            &selection::revisions(&prepared.targets),
        )
    } else {
        command.args(&prepared.targets);
        operation_process::run(&mut command, token, progress, None)
    }
    .map_err(|e| e.to_string());
    drop(server);
    let inspect = Cancel::default();
    let (directory, head, branch, _) = repo.worktree_head(&inspect)?;
    let state = repo.operation_state_at(&directory, branch.is_none(), &inspect);
    let empty = match &state {
        Ok(state) => EmptyCommit::read_for_state(repo, state, &inspect)?,
        Err(_) => None,
    };
    let status = classify(&command, &state, empty.is_some());
    // Never reapply an already-written prefix. Git normally rejects dirty
    // index/worktree before starting the sequence; otherwise use Continue.
    let retry = (status == Status::LocalChanges
        && directory == prepared.directory
        && head == prepared.head
        && branch == prepared.branch
        && state
            .as_ref()
            .is_ok_and(|s| !s.in_progress() && s.conflicts.is_empty()))
    .then(|| prepared.clone());
    let recovery = if matches!(status, Status::Conflicts | Status::Empty) {
        Recovery::at(directory, head, branch)
            .and_then(|snapshot| snapshot.verify(repo, &inspect))
            .ok()
    } else {
        None
    };
    Ok(Report {
        recovery,
        retry,
        command,
        state,
        empty,
        status,
    })
}

/// Stashes are Git-owned durable recovery objects. A failed/unfinished retry
/// retains its stash and reports the OID for the existing Stashes UI.
pub struct SavedReport {
    pub report: Option<Report>,
    pub saved: Option<String>,
    pub error: Option<String>,
}
impl Prepared {
    pub fn save_and_execute(
        &self,
        repo: &Repository,
        editor: &OsStr,
        requests: Option<&Requests>,
        token: &Cancel,
        progress: &Progress,
    ) -> Result<SavedReport, String> {
        let mut session = crate::update_session::Session::begin(repo, token)?;
        self.validate(repo, token)?;
        if editor.is_empty() {
            return Err("Commit editor is unavailable".into());
        }
        let save = session.save("Plico: before Cherry-pick", token, progress);
        let mut result = SavedReport {
            report: None,
            saved: session.saved_oid().map(str::to_owned),
            error: None,
        };
        match save {
            Ok(output)
                if output.status.success()
                    && output.stopped.is_none()
                    && output.input_error.is_none() => {}
            Ok(output) => {
                result.error = Some(format!(
                    "Could not save local changes: {}",
                    String::from_utf8_lossy(&output.stderr.bytes())
                ));
                return Ok(result);
            }
            Err(error) => {
                result.error = Some(error);
                return Ok(result);
            }
        }
        match execute_locked(repo, self, editor, requests, token, progress) {
            Ok(report) => result.report = Some(report),
            Err(error) => {
                result.error = Some(error);
                return Ok(result);
            }
        }
        if result
            .report
            .as_ref()
            .is_some_and(|report| report.status == Status::Success)
        {
            match session.finish(crate::update_session::UpdateResult::Success, true, progress) {
                Ok(output)
                    if output.as_ref().is_none_or(|output| {
                        output.status.success()
                            && output.stopped.is_none()
                            && output.input_error.is_none()
                    }) => {}
                Ok(_) => result.error = Some(
                    "Could not restore saved changes; review the retained stash and working tree"
                        .into(),
                ),
                Err(error) => result.error = Some(error),
            }
            result.saved = session.saved_oid().map(str::to_owned);
            // A stash restore conflict is a new conflict, even after successful picks.
            if let Some(report) = &mut result.report {
                report.state = repo.operation_state(&Cancel::default());
                if report
                    .state
                    .as_ref()
                    .is_ok_and(|state| !state.conflicts.is_empty())
                {
                    report.status = Status::Conflicts;
                }
            }
        }
        Ok(result)
    }
}

fn classify(
    command: &Result<Outcome, String>,
    state: &Result<State, String>,
    empty: bool,
) -> Status {
    match (command, state) {
        (Ok(output), _) if output.stopped.is_some() => Status::Cancelled,
        (_, Ok(state)) if !state.conflicts.is_empty() => Status::Conflicts,
        (Ok(output), Ok(state))
            if output.status.success() && output.input_error.is_none() && !state.in_progress() =>
        {
            Status::Success
        }
        _ if empty => Status::Empty,
        (Ok(output), _)
            if output
                .events
                .contains(Event::UntrackedFilesWouldBeOverwritten) =>
        {
            Status::UntrackedFiles
        }
        (Ok(output), _)
            if output
                .events
                .contains(Event::ApplyChangesWouldBeOverwritten) =>
        {
            Status::LocalChanges
        }
        _ => Status::Failed,
    }
}
