//! Repository operation markers based on Rebased GitRepositoryReader.
//! Conflict paths come from unmerged index entries, independently of operation type.
use std::path::PathBuf;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    None,
    Merge,
    RebaseApply,
    RebaseMerge,
    CherryPick,
    Revert,
    Sequencer,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub operation: Operation,
    pub detached: bool,
    pub rebase_branch: Option<String>,
    pub conflicts: Vec<PathBuf>,
}

/// Cheap invalidation key for operation chrome, independent of branch refs.
/// Includes the per-worktree index because resolving conflicts need not move HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    directory: PathBuf,
    markers: Vec<Option<MarkerStamp>>,
    #[cfg(windows)]
    linux: Option<Vec<Option<LinuxStamp>>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct MarkerStamp {
    directory: bool,
    len: u64,
    modified: Option<std::time::SystemTime>,
}
#[cfg(windows)]
type LinuxStamp = (u64, u32, u64, i64, i64);
impl Observation {
    pub fn read(repo: &crate::git::Repository, token: &crate::git::Cancel) -> Result<Self, String> {
        #[cfg(windows)]
        if let Some(result) = crate::git::wsl::query(
            &repo.path,
            &[std::ffi::OsStr::new("@operation-markers")],
            token,
        ) {
            let (path, stamps): (String, Vec<Option<LinuxStamp>>) =
                serde_json::from_slice(&result?.data()?).map_err(|e| e.to_string())?;
            if stamps.len() != 11 {
                return Err("Incomplete WSL operation sample".into());
            }
            return Ok(Self {
                directory: crate::git::wsl::unc_path(&repo.path, &path)?,
                markers: Vec::new(),
                linux: Some(stamps),
            });
        }
        let directory = repo.editor_directory(token)?;
        let mut markers = Vec::new();
        for name in [
            "HEAD",
            "index",
            "MERGE_HEAD",
            "rebase-apply",
            "rebase-apply/head-name",
            "rebase-merge",
            "rebase-merge/head-name",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "sequencer",
            "sequencer/todo",
        ] {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            let value = match std::fs::symlink_metadata(directory.join(name)) {
                Ok(meta) => Some(MarkerStamp {
                    directory: meta.is_dir(),
                    len: meta.len(),
                    modified: meta.modified().ok(),
                }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.to_string()),
            };
            markers.push(value);
        }
        Ok(Self {
            directory,
            markers,
            #[cfg(windows)]
            linux: None,
        })
    }
}

/// Only acknowledge stable reads. Failed or concurrent writes are retried by
/// the caller, never cached as a normal/no-operation state.
pub fn observe(
    repo: &crate::git::Repository,
    previous: Option<&Observation>,
    token: &crate::git::Cancel,
) -> Result<Option<(Observation, State)>, String> {
    let mut trace =
        crate::performance_trace::Span::new("request", "operation-observe", Some(&repo.path));
    trace.outcome("error");
    let next = Observation::read(repo, token)?;
    if previous == Some(&next) {
        trace.outcome("unchanged");
        return Ok(None);
    }
    let state = repo.review_operation_state(&next.directory, token)?;
    if Observation::read(repo, token)? != next {
        return Err("Operation state changed while observing repository".into());
    }
    trace.outcome("changed");
    Ok(Some((next, state)))
}
impl State {
    pub fn in_progress(&self) -> bool {
        self.operation != Operation::None
    }
}
