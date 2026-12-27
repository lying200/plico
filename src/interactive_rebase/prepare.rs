//! Read-only gate for GitInteractiveRebaseAction / GitSingleCommitEditingAction.
//! A prepared snapshot is not authorization: validate again under the write queue.
use crate::{
    git::{Cancel, ReadMode, Repository, is_oid},
    published_commits::Protection,
    squash_check,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    thread,
};

const CHANGED: &str = "Repository changed; reopen the rebase plan";

#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    repository: PathBuf,
    snapshot: Snapshot,
    target: String,
    /// None means --root; UI must confirm the initial-commit warning first.
    base: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    directory: PathBuf,
    head: String,
    branch: Option<String>,
    refs: String,
    shallow: (bool, HashSet<String>),
}

impl Prepared {
    pub fn repository(&self) -> Repository {
        Repository::new(&self.repository)
    }
    /// For writes, use only after validation under the operation queue.
    pub fn directory(&self) -> &Path {
        &self.snapshot.directory
    }
    pub fn head(&self) -> &str {
        &self.snapshot.head
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub(crate) fn branch(&self) -> Option<&str> {
        self.snapshot.branch.as_deref()
    }
    pub fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }
    pub fn initial(&self) -> bool {
        self.base.is_none()
    }
    pub fn prepare(
        repo: &Repository,
        target: &str,
        protection: Protection<'_>,
        token: &Cancel,
    ) -> Result<Self, String> {
        if !is_oid(target) {
            return Err("Invalid rebase commit".into());
        }
        let snapshot = Snapshot::read(repo, token)?;
        let base = snapshot.checked_base(repo, target, protection, token)?;
        Ok(Self {
            repository: repo.path.clone(),
            snapshot,
            target: target.into(),
            base,
        })
    }
    pub fn validate(&self, protection: Protection<'_>, token: &Cancel) -> Result<(), String> {
        let repo = self.repository();
        self.snapshot.verify(&repo, token)?;
        let base = self
            .snapshot
            .checked_base(&repo, &self.target, protection, token)?;
        if base != self.base {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

impl Snapshot {
    fn read(repo: &Repository, token: &Cancel) -> Result<Self, String> {
        thread::scope(|scope| {
            let refs = scope.spawn(|| squash_check::inventory(repo, token));
            let (directory, head, branch, shallow) = repo.worktree_head(token)?;
            let shallow = repo.boundaries(shallow, ReadMode::Host, token)?;
            let refs = refs.join().map_err(|_| "Rebase reference query failed")??;
            let state = repo.operation_state_at(&directory, branch.is_none(), token)?;
            if state.in_progress() || !state.conflicts.is_empty() {
                return Err("Finish the current Git operation before interactive rebase".into());
            }
            if crate::commit_recovery::pending(&directory)?.is_some() {
                return Err("Resolve pending index recovery before interactive rebase".into());
            }
            Ok(Self {
                directory,
                head,
                branch,
                refs,
                shallow,
            })
        })
    }

    fn verify(&self, repo: &Repository, token: &Cancel) -> Result<(), String> {
        if Self::read(repo, token)? != *self {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn check_ancestry(
        &self,
        repo: &Repository,
        target: &str,
        token: &Cancel,
    ) -> Result<(), String> {
        if target == self.head {
            return Ok(());
        }
        match repo.text(&["merge-base", "--is-ancestor", target, &self.head], token) {
            Ok(_) => Ok(()),
            Err(error) if error.is_empty() => {
                Err("Selected commit does not belong to HEAD history".into())
            }
            Err(error) => Err(error),
        }
    }

    /// Both preview and write-time validation bracket the history and policy
    /// queries with fresh snapshots. No third snapshot is needed for a write.
    fn checked_base(
        &self,
        repo: &Repository,
        target: &str,
        protection: Protection<'_>,
        token: &Cancel,
    ) -> Result<Option<String>, String> {
        if self.shallow.1.contains(target) {
            return Err(
                "Cannot rebase from a shallow boundary; fetch complete history first".into(),
            );
        }
        // The checks share fixed commit IDs. Keep at most three concurrent
        // reads, all subject to the normal Git read slots and cancellation.
        let base = thread::scope(|scope| -> Result<Option<String>, String> {
            let ancestry = scope.spawn(|| self.check_ancestry(repo, target, token));
            // Both policies concern remote-tracking refs only. The final
            // inventory check also catches a newly added remote branch.
            let has_remotes = self
                .refs
                .lines()
                .any(|row| row.starts_with("refs/remotes/"));
            let protected = has_remotes.then(|| {
                scope.spawn(|| squash_check::protected_containing(repo, target, protection, token))
            });
            let metadata = repo.text(&["rev-list", "--parents", "-n", "1", target, "--"], token)?;
            let fields: Vec<_> = metadata.split_whitespace().collect();
            if fields.first().copied() != Some(target) || fields.iter().any(|id| !is_oid(id)) {
                return Err("Invalid rebase commit metadata".into());
            }
            if fields.len() > 2 {
                return Err("Cannot start interactive rebase from a merge commit".into());
            }
            ancestry
                .join()
                .map_err(|_| "Rebase ancestry check failed")??;
            if let Some(protected) = protected
                && let Some(branch) = protected
                    .join()
                    .map_err(|_| "Rebase protection check failed")??
            {
                return Err(format!(
                    "Cannot rebase commits published to protected branch {branch}"
                ));
            }
            Ok(fields.get(1).map(|s| (*s).into()))
        })?;
        self.verify(repo, token)?;
        Ok(base)
    }
}
