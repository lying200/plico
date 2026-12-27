//! Read-only Git access. Commands are bounded, cancellable, and never invoke external diffs.
#[path = "git_history_inputs.rs"]
mod history_inputs;
#[path = "git_push_changes.rs"]
mod push_changes;
#[cfg(windows)]
mod read_slots;
#[cfg(windows)]
pub(crate) mod wsl;
pub(crate) use history_inputs::HistoryInputs;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
pub(crate) use wsl::location as wsl_location;

pub type Result<T> = std::result::Result<T, String>;
pub const HISTORY_PAGE: usize = 1000;
pub const HISTORY_MAX: usize = 10_000;
pub const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
const OUTPUT_OVERFLOW: &str = "Git output exceeds the 8 MiB limit; choose a smaller scope";
/// A raw Git author identity (before mailmap substitution).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Author {
    pub name: String,
    pub email: String,
}
impl Author {
    pub fn exact_name(&self) -> String {
        match (self.name.is_empty(), self.email.is_empty()) {
            (true, _) => self.email.clone(),
            (_, true) => self.name.clone(),
            _ => format!("{} <{}>", self.name, self.email),
        }
    }
}

/// Rebased GitLogProvider text, date, resolved author and structure filters. Hash lookup has priority.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFilter {
    pub text: String,
    pub regex: bool,
    pub match_case: bool,
    /// Fixed Unix-second bounds; shared by metadata and graph queries.
    pub after: Option<i64>,
    pub before: Option<i64>,
    /// None means no User filter; Some(empty) means no resolved identities.
    pub authors: Option<Vec<Author>>,
    /// Literal repository-relative paths. Multiple entries form a union.
    pub paths: Vec<String>,
}
impl LogFilter {
    /// Presentation flags alone do not restrict history. An explicitly empty
    /// author selection does: it matches no commits rather than all commits.
    pub(crate) fn is_active(&self) -> bool {
        !self.text.trim().is_empty()
            || self.after.is_some()
            || self.before.is_some()
            || self.authors.is_some()
            || !self.paths.is_empty()
    }

    /// Rebased fromHash: every token must be a 7–64 digit hex prefix.
    pub fn hashes(&self) -> Option<Vec<String>> {
        let words: Vec<_> = self
            .text
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .collect();
        if words.is_empty()
            || words
                .iter()
                .any(|s| !(7..=64).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        Some(words.into_iter().map(str::to_ascii_lowercase).collect())
    }
    pub(crate) fn arguments(&self) -> Vec<String> {
        let mut args = Vec::new();
        if !self.paths.is_empty() {
            args.extend(["--full-history".into(), "--simplify-merges".into()]);
        }
        if let Some(after) = self.after {
            args.push(format!("--after=@{after}"));
        }
        if let Some(before) = self.before {
            args.push(format!("--before=@{before}"));
        }
        let has_text = !self.text.trim().is_empty();
        if !has_text && self.authors.is_none() {
            return args;
        }
        // Git shares regexp/case flags between --grep and --author, as does
        // Rebased GitLogProvider. Without TEXT_FILTER it uses extended regex.
        let regexp = !has_text || (self.regex && crate::log_pattern::use_regex(&self.text));
        if has_text {
            args.push(format!("--grep={}", self.text));
        }
        args.push(
            if regexp {
                "--extended-regexp"
            } else {
                "--fixed-strings"
            }
            .into(),
        );
        if !has_text || !self.match_case {
            args.push("--regexp-ignore-case".into());
        }
        if let Some(authors) = &self.authors {
            for author in authors {
                let exact = author.exact_name();
                let pattern = if regexp {
                    // UserNameRegex.EXTENDED_INSTANCE: anchor the whole identity
                    // and escape user data, never interpret an author's regexp.
                    let mut pattern = String::from("^");
                    for ch in exact.chars() {
                        if "\\.^$*+-?()[]{}|".contains(ch) {
                            pattern.push('\\');
                        }
                        pattern.push(ch);
                    }
                    pattern.push('$');
                    pattern
                } else {
                    exact
                };
                args.push(format!("--author={pattern}"));
            }
        }
        args
    }

    pub(crate) fn validate_paths(&self) -> Result<()> {
        if self.paths.len() > 128
            || self
                .paths
                .iter()
                .map(|p| p.encode_utf16().count() + 3)
                .sum::<usize>()
                > 8192
        {
            return Err("Paths filter exceeds 128 paths / 8192 UTF-16 units".into());
        }
        for path in &self.paths {
            if path == "." {
                continue;
            }
            if path.is_empty()
                || path.contains(['\0', '\\', ':'])
                || path.starts_with('/')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
            {
                return Err("Paths must be repository-relative paths separated by /".into());
            }
        }
        Ok(())
    }
    pub(crate) fn matches_no_authors(&self) -> bool {
        self.authors.as_ref().is_some_and(Vec::is_empty)
    }
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
/// Graph-only data: hidden commits do not need subjects, people or refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopologyCommit {
    pub id: String,
    pub parents: Vec<String>,
}
pub struct TopologyPage {
    pub commits: Vec<TopologyCommit>,
    pub more: bool,
}
#[derive(Clone, Debug)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub shallow_boundary: bool,
    /// Unix seconds for ordering across repository histories.
    pub committer_timestamp: i64,
    pub author: String,
    pub date: String,
    pub subject: String,
    pub refs: Vec<RefLabel>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefKind {
    Head,
    Local,
    Remote,
    Tag,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLabel {
    pub kind: RefKind,
    pub name: String,
}
#[derive(Clone, Debug)]
pub struct Branch {
    pub name: String,
    pub id: String,
}
#[derive(Clone, Debug)]
pub struct Tag {
    pub name: String,
    /// Peeled commit ID; tags pointing to trees or blobs are excluded.
    pub id: String,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub head_id: Option<String>,
    pub included_in_head: Arc<HashSet<String>>,
    pub current_branch: Option<String>,
    pub ref_titles: Arc<HashMap<String, String>>,
    /// Full local ref name to its remote-tracking display name (e.g. origin/main).
    /// Kept separate from commit decorations, since multiple refs may share an OID.
    pub tracked_branches: Arc<HashMap<String, String>>,
    pub commits: Vec<Commit>,
    pub branches: Vec<Branch>,
    pub tags: Vec<Tag>,
    pub tips: Vec<String>,
    pub more: bool,
    pub shallow: bool,
}
/// Details consume decorated rows and must recheck the same shallow boundary
/// after file comparisons. They do not consume the Log's HEAD reachability.
pub(crate) struct SelectionRows {
    pub commits: Vec<Commit>,
    pub shallow: (bool, HashSet<String>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
    Commit,
    WorkingTree,
    Unstaged,
    Staged,
    Untracked,
    Ignored,
    Conflict,
}
impl Area {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::WorkingTree => "Changes",
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Untracked => "Untracked",
            Self::Ignored => "Ignored Files",
            Self::Conflict => "Conflict",
        }
    }
}
/// Net HEAD-to-working-tree metadata for the non-staging Commit workflow.
/// Kept separate from index/working-tree review areas until the Commit UI migrates.
#[derive(Clone, Debug)]
pub struct WorkingTreeChange {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub status: String,
}
#[derive(Clone, Debug)]
pub struct Change {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub status: String,
    pub area: Area,
}
impl Change {
    pub fn label(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}
#[derive(Debug)]
pub struct Details {
    pub message: String,
    pub author: String,
    pub authored: String,
    pub committer: String,
    pub committed: String,
    pub base: String,
    pub files: Vec<Change>,
}
#[derive(Clone, Debug)]
pub struct Repository {
    pub path: PathBuf,
}

/// The rollback planner also builds a changes snapshot. Its reads must use
/// exactly the same host Git and configuration as the subsequent operation.
#[derive(Clone, Copy)]
pub(crate) enum ReadMode {
    Host,
    Review,
}
impl ReadMode {
    pub(crate) fn text(self, repo: &Repository, args: &[&str], token: &Cancel) -> Result<String> {
        utf8(self.read(
            repo,
            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
            token,
        )?)
    }
    pub(crate) fn read(
        self,
        repo: &Repository,
        args: &[&OsStr],
        token: &Cancel,
    ) -> Result<Vec<u8>> {
        match self {
            Self::Host => repo.read(args, token),
            Self::Review => repo.review_read(args, token),
        }
    }
    pub(crate) fn head(self, repo: &Repository, token: &Cancel) -> Result<Option<String>> {
        match self {
            Self::Host => crate::commit_operation::head(repo, token),
            Self::Review => repo.review_head(token),
        }
    }
}

fn utf8(data: Vec<u8>) -> Result<String> {
    String::from_utf8(data).map_err(|_| "Non-UTF-8 text cannot be displayed safely".into())
}
pub fn is_oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(crate) fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes.to_vec()).into())
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(
            std::str::from_utf8(bytes).map_err(|_| "Non-UTF-8 path is unsupported on Windows")?,
        ))
    }
}
impl Repository {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
    /// Pull dialog inventory from local remote-tracking refs; no network IO.
    /// GitOutgoingCommitsProvider: existing target difference, or new target
    /// excluding this remote's refs with the upstream 1,000-commit ceiling.
    /// Existing targets are paged locally rather than retained in one large list.
    pub fn outgoing_commits(
        &self,
        source_oid: &str,
        target: &crate::push_target::Target,
        offset: usize,
        limit: usize,
        token: &Cancel,
    ) -> Result<crate::push_target::Outgoing> {
        self.outgoing_commits_checked(source_oid, target, offset, limit, None, token)
    }
    /// Repository-level Push preview needs the entire outgoing range, not the
    /// current UI page. Keep the same remote-ref snapshot throughout traversal.
    /// A local memory budget fails explicitly rather than returning a partial
    /// range disguised as complete. New-branch previews retain upstream's 1000
    /// commit ceiling, exposed through `capped`.
    pub fn outgoing_preview_commits(
        &self,
        source_oid: &str,
        target: &crate::push_target::Target,
        expected: Option<&str>,
        max_commits: usize,
        token: &Cancel,
    ) -> Result<crate::push_target::Outgoing> {
        let mut commits = Vec::new();
        let mut references: Option<std::sync::Arc<str>> = expected.map(Into::into);
        loop {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            let remaining = max_commits.saturating_sub(commits.len());
            // Even at the budget boundary query one item, distinguishing a
            // genuinely empty range from an omitted non-empty remainder.
            let page = self.outgoing_commits_checked(
                source_oid,
                target,
                commits.len(),
                remaining.clamp(1, 100),
                references.as_deref(),
                token,
            )?;
            if page.commits.len() > remaining {
                return Err("Outgoing preview exceeds the commit limit".into());
            }
            references = Some(page.references.clone());
            commits.extend(page.commits);
            if !page.more {
                return Ok(crate::push_target::Outgoing {
                    commits,
                    more: false,
                    capped: page.capped,
                    references: page.references,
                });
            }
            if remaining == 0 || commits.len() >= max_commits {
                return Err("Outgoing preview exceeds the commit limit".into());
            }
        }
    }
    /// Reject pagination across changed remote refs, including changes during
    /// the log command. Retain only ref metadata, not the full outgoing history.
    pub fn outgoing_commits_checked(
        &self,
        source_oid: &str,
        target: &crate::push_target::Target,
        offset: usize,
        limit: usize,
        expected: Option<&str>,
        token: &Cancel,
    ) -> Result<crate::push_target::Outgoing> {
        let inventory = || -> Result<String> {
            let mut refs = self.text(
                &[
                    "for-each-ref",
                    "--format=%(refname)%09%(objectname)%09%(symref)",
                    &format!("refs/remotes/{}/", target.remote),
                ],
                token,
            )?;
            if target.special && !target.new_branch {
                refs.push_str(&self.text(
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{}^{{commit}}", target.branch),
                    ],
                    token,
                )?);
            }
            Ok(refs)
        };
        let references = inventory()?;
        if expected.is_some_and(|previous| previous != references) {
            return Err("Push references changed; reopen the push dialog".into());
        }
        if !is_oid(source_oid) {
            return Err("Invalid push source object ID".into());
        }
        if !self
            .fetch_specs(token)?
            .iter()
            .any(|s| s.remote() == target.remote)
        {
            return Err("Push remote is no longer available".into());
        }
        let resolved = self.text(
            &["rev-parse", "--verify", &format!("{source_oid}^{{commit}}")],
            token,
        )?;
        if resolved.trim() != source_oid {
            return Err("Push source is not a commit".into());
        }
        if target.new_branch && offset >= 1000 {
            return Ok(crate::push_target::Outgoing {
                commits: Vec::new(),
                more: false,
                capped: true,
                references: references.into(),
            });
        }
        let limit = limit.clamp(1, 1000).min(if target.new_branch {
            1000 - offset
        } else {
            1000
        });
        let count = if target.new_branch {
            (limit + 1).min(1000 - offset)
        } else {
            limit + 1
        };
        let mut args = vec![
            "-c".to_owned(),
            "log.mailmap=false".into(),
            "log".into(),
            "--no-patch".into(),
            "--no-notes".into(),
            "--no-decorate".into(),
            "--no-show-signature".into(),
            "--encoding=UTF-8".into(),
            "--date=iso-strict".into(),
            "-z".into(),
            "--format=%H%x00%P%x00%an%x00%ad%x00%s%x00%ct".into(),
            format!("--max-count={count}"),
            format!("--skip={offset}"),
        ];
        if target.new_branch {
            args.extend([
                source_oid.to_owned(),
                "--not".into(),
                format!("--remotes={}", target.remote),
            ]);
        } else {
            let reference = if target.special {
                target.branch.clone()
            } else {
                format!("refs/remotes/{}/{}", target.remote, target.branch)
            };
            // Resolve names before constructing a revision expression. An invalid
            // or disappeared target is an error, never an empty outgoing list.
            let base = self.text(
                &[
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{reference}^{{commit}}"),
                ],
                token,
            )?;
            let base = base.trim();
            if !is_oid(base) {
                return Err("Invalid push destination object ID".into());
            }
            args.push(format!("{base}..{source_oid}"));
        }
        args.push("--".into());
        let mut commits = parse_history(
            &self.text(&args.iter().map(String::as_str).collect::<Vec<_>>(), token)?,
        )?;
        let more = commits.len() > limit;
        commits.truncate(limit);
        let capped = target.new_branch && offset + commits.len() >= 1000;
        if inventory()? != references {
            return Err("Push references changed; reopen the push dialog".into());
        }
        Ok(crate::push_target::Outgoing {
            commits,
            more,
            capped,
            references: references.into(),
        })
    }
    pub fn pull_targets(&self, token: &Cancel) -> Result<crate::pull::Targets> {
        let remotes = self
            .fetch_specs(token)?
            .into_iter()
            .map(|s| s.remote().to_owned())
            .collect::<Vec<_>>();
        let refs = self.text(
            &[
                "for-each-ref",
                "--format=%(refname)%09%(symref)",
                "refs/remotes/",
            ],
            token,
        )?;
        let mut branches = Vec::new();
        let mut known_refs = HashSet::new();
        for line in refs.lines() {
            let (name, symref) = line
                .split_once('\t')
                .ok_or("Malformed remote branch record")?;
            if !symref.is_empty() {
                continue;
            }
            if let Some(target) = crate::pull::parse_remote_ref(name, &remotes) {
                known_refs.insert(name);
                branches.push(target);
            }
        }
        let current_branch = self
            .text(&["symbolic-ref", "--quiet", "--short", "HEAD"], token)
            .ok()
            .map(|s| s.trim_end_matches(['\r', '\n']).to_owned());
        let tracked = if let Some(branch) = &current_branch {
            let reference = format!("refs/heads/{branch}");
            let upstream = self.text(
                &[
                    "for-each-ref",
                    "--format=%(refname)%09%(upstream)",
                    &reference,
                ],
                token,
            )?;
            upstream
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(name, _)| *name == reference)
                .and_then(|(_, upstream)| {
                    known_refs
                        .contains(upstream)
                        .then(|| crate::pull::parse_remote_ref(upstream, &remotes))
                        .flatten()
                })
        } else {
            None
        };
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        Ok(crate::pull::Targets {
            remotes,
            branches,
            current_branch,
            tracked,
        })
    }
    /// Read per-worktree operation markers and unmerged index paths, without
    /// inferring conflict state from a failed command's translated stderr.
    pub fn operation_state(&self, token: &Cancel) -> Result<crate::operation_state::State> {
        let directory = self.editor_directory(token)?;
        self.operation_state_in(&directory, token)
    }
    pub(crate) fn operation_state_in(
        &self,
        directory: &Path,
        token: &Cancel,
    ) -> Result<crate::operation_state::State> {
        let detached = self
            .text(&["symbolic-ref", "--quiet", "HEAD"], token)
            .is_err();
        self.operation_state_at(directory, detached, token)
    }
    /// Reuse identity freshly read by the caller within this same check, never
    /// a cached dialog snapshot. Markers and unmerged index entries are always
    /// read again, including for linked worktrees.
    pub(crate) fn operation_state_at(
        &self,
        directory: &Path,
        detached: bool,
        token: &Cancel,
    ) -> Result<crate::operation_state::State> {
        self.read_operation_state(directory, detached, ReadMode::Host, token)
    }
    pub(crate) fn review_operation_state(
        &self,
        directory: &Path,
        token: &Cancel,
    ) -> Result<crate::operation_state::State> {
        let detached = self.review_branch(token)?.is_none();
        self.read_operation_state(directory, detached, ReadMode::Review, token)
    }
    /// For callers that already read the index themselves or only need to
    /// validate the operation markers (for example a sequencer queue).
    pub(crate) fn operation_markers_at(
        directory: &Path,
    ) -> Result<(crate::operation_state::Operation, Option<String>)> {
        use crate::operation_state::Operation;
        let mut operation = Operation::None;
        for (marker, state) in [
            ("MERGE_HEAD", Operation::Merge),
            ("rebase-apply", Operation::RebaseApply),
            ("rebase-merge", Operation::RebaseMerge),
            ("CHERRY_PICK_HEAD", Operation::CherryPick),
            ("REVERT_HEAD", Operation::Revert),
            ("sequencer", Operation::Sequencer),
        ] {
            if directory
                .join(marker)
                .try_exists()
                .map_err(|e| e.to_string())?
            {
                operation = state;
                break;
            }
        }
        // GitSequencerTodoReader: a manual commit after resolving a conflict
        // removes *_HEAD while a multi-commit sequence is still in progress.
        if operation == Operation::Sequencer {
            match std::fs::File::open(directory.join("sequencer/todo")) {
                Ok(file) => {
                    let mut prefix = Vec::new();
                    file.take(7)
                        .read_to_end(&mut prefix)
                        .map_err(|e| e.to_string())?;
                    if prefix.starts_with(b"pick ") {
                        operation = Operation::CherryPick;
                    } else if prefix.starts_with(b"revert ") {
                        operation = Operation::Revert;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let rebase_dir = match operation {
            Operation::RebaseApply => Some("rebase-apply"),
            Operation::RebaseMerge => Some("rebase-merge"),
            _ => None,
        };
        let rebase_branch = if let Some(rebase_dir) = rebase_dir {
            match std::fs::File::open(directory.join(rebase_dir).join("head-name")) {
                Ok(file) => {
                    let mut value = String::new();
                    file.take(4097)
                        .read_to_string(&mut value)
                        .map_err(|e| e.to_string())?;
                    if value.len() > 4096 {
                        return Err("Rebase branch name exceeds limit".into());
                    }
                    value
                        .trim_end_matches(['\r', '\n'])
                        .strip_prefix("refs/heads/")
                        .map(str::to_owned)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.to_string()),
            }
        } else {
            None
        };
        Ok((operation, rebase_branch))
    }
    fn read_operation_state(
        &self,
        directory: &Path,
        detached: bool,
        mode: ReadMode,
        token: &Cancel,
    ) -> Result<crate::operation_state::State> {
        use crate::operation_state::State;
        let (operation, rebase_branch) = Self::operation_markers_at(directory)?;
        let unmerged = mode.read(
            self,
            &[
                OsStr::new("ls-files"),
                OsStr::new("--unmerged"),
                OsStr::new("-z"),
            ],
            token,
        )?;
        let mut conflicts = std::collections::BTreeSet::new();
        for record in unmerged
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let separator = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or("Malformed unmerged index entry")?;
            conflicts.insert(path_from_bytes(&record[separator + 1..])?);
        }
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        Ok(State {
            operation,
            detached,
            rebase_branch,
            conflicts: conflicts.into_iter().collect(),
        })
    }
    /// Rebased updater default resolution; read errors fall back as upstream does,
    /// but cancellation must propagate instead of silently selecting merge.
    pub fn default_update_method(&self, token: &Cancel) -> Result<crate::update_method::Method> {
        let branch = self
            .text(&["symbolic-ref", "--quiet", "--short", "HEAD"], token)
            .ok();
        let branch_value = branch.as_ref().and_then(|branch| {
            self.text(
                &[
                    "config",
                    "--get",
                    &format!("branch.{}.rebase", branch.trim_end_matches(['\r', '\n'])),
                ],
                token,
            )
            .ok()
        });
        let pull_value = self.text(&["config", "--get", "pull.rebase"], token).ok();
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        Ok(crate::update_method::resolve(
            branch_value
                .as_deref()
                .map(|v| v.trim_end_matches(['\r', '\n'])),
            pull_value
                .as_deref()
                .map(|v| v.trim_end_matches(['\r', '\n'])),
        ))
    }
    /// Inventory for explicit remote operations. No URLs, authentication or network IO.
    pub fn fetch_specs(&self, token: &Cancel) -> Result<Vec<crate::fetch::Spec>> {
        let text = self.text(&["remote"], token)?;
        let mut specs = Vec::new();
        for remote in text.lines().filter(|name| !name.is_empty()) {
            if specs.len() >= 4096 {
                return Err("Remote count exceeds the 4096 limit".into());
            }
            specs.push(crate::fetch::Spec::new(remote.to_owned())?);
        }
        Ok(specs)
    }
    pub fn is_shallow(&self, token: &Cancel) -> Result<bool> {
        self.shallow_with(ReadMode::Host, token)
    }
    pub fn review_is_shallow(&self, token: &Cancel) -> Result<bool> {
        self.shallow_with(ReadMode::Review, token)
    }
    fn shallow_with(&self, mode: ReadMode, token: &Cancel) -> Result<bool> {
        match mode
            .text(self, &["rev-parse", "--is-shallow-repository"], token)?
            .trim()
        {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("Invalid shallow repository state".into()),
        }
    }
    /// GitUnshallowRepositoryAction uses the default fetch remote, not every remote.
    /// Revalidate on the worker rather than trusting a displayed Log snapshot.
    pub fn unshallow_spec(&self, token: &Cancel) -> Result<crate::fetch::Spec> {
        if !self.is_shallow(token)? {
            return Err("Repository already has complete history".into());
        }
        let targets = self.pull_targets(token)?;
        let remote = crate::fetch::default_remote(
            &targets.remotes,
            targets
                .tracked
                .as_ref()
                .map(|target| target.remote.as_str()),
        )
        .ok_or("No default remote to fetch")?;
        let mut spec = crate::fetch::Spec::new(remote.to_owned())?;
        spec.unshallow = true;
        Ok(spec)
    }
    pub(crate) fn command(&self) -> Command {
        let mut c = self.operation_command();
        c.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0");
        c
    }
    /// Explicit operation command. System credential helpers remain configured;
    /// app-owned AskPass/authentication policy must be added before UI exposure.
    pub(crate) fn operation_command(&self) -> Command {
        let mut c = Command::new("git");
        c.args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(&self.path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_NO_LAZY_FETCH")
        .env_remove("GIT_OPTIONAL_LOCKS");
        // The selected repository, not the launching terminal's Git scope,
        // determines every command's worktree/index/object database.
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
        ] {
            c.env_remove(key);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c
    }
    /// Backend Fetch; callers must refresh real repository state on every outcome.
    /// This does not yet provide Rebased's app-owned HTTP/SSH authentication UI.
    pub fn fetch(
        &self,
        spec: &crate::fetch::Spec,
        token: &Cancel,
        progress: &crate::operation_process::Progress,
    ) -> Result<crate::operation_process::Outcome> {
        self.fetch_inner(spec, token, progress, None)
    }
    /// Explicit HTTP AskPass path. `requests` must belong to this operation/token.
    /// SSH authentication and HTTP credential reuse/UI remain separate layers.
    pub fn fetch_authenticated(
        &self,
        spec: &crate::fetch::Spec,
        token: &Cancel,
        progress: &crate::operation_process::Progress,
        requests: &crate::auth_request::Requests,
        helper: &std::path::Path,
    ) -> Result<crate::operation_process::Outcome> {
        if !helper.is_absolute() || !helper.is_file() {
            return Err("Authentication helper is unavailable".into());
        }
        self.fetch_inner(spec, token, progress, Some((requests, helper)))
    }
    fn fetch_inner(
        &self,
        spec: &crate::fetch::Spec,
        token: &Cancel,
        progress: &crate::operation_process::Progress,
        auth: Option<(&crate::auth_request::Requests, &std::path::Path)>,
    ) -> Result<crate::operation_process::Outcome> {
        let _guard = self.operation_guard(token)?;
        // Only configured remote names are accepted, never a caller-provided URL.
        if !self
            .fetch_specs(token)?
            .iter()
            .any(|known| known.remote() == spec.remote())
        {
            return Err("Fetch remote is no longer configured".into());
        }
        if spec.unshallow
            && self
                .text(&["rev-parse", "--is-shallow-repository"], token)?
                .trim()
                != "true"
        {
            return Err("Repository already has complete history".into());
        }
        let mut command = self.operation_command();
        command.args(spec.args()?);
        crate::authenticated_command::run(&mut command, auth, token, progress, None, |_| true)
    }
    pub(crate) fn operation_guard(&self, token: &Cancel) -> Result<crate::operation_queue::Guard> {
        crate::operation_queue::acquire(self.operation_key(token)?, token)
    }
    pub(crate) fn operation_key(&self, token: &Cancel) -> Result<PathBuf> {
        self.common_directory(ReadMode::Host, token)
    }
    pub(crate) fn common_directory(&self, mode: ReadMode, token: &Cancel) -> Result<PathBuf> {
        let common = mode.read(
            self,
            &[
                OsStr::new("rev-parse"),
                OsStr::new("--path-format=absolute"),
                OsStr::new("--git-common-dir"),
            ],
            token,
        )?;
        let common = common.strip_suffix(b"\n").unwrap_or(&common);
        let common = common.strip_suffix(b"\r").unwrap_or(common);
        let common = path_from_bytes(common)?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        Ok(common)
    }
    pub fn editor_directory(&self, token: &Cancel) -> Result<PathBuf> {
        self.git_directory(ReadMode::Host, token)
    }
    /// Resolve a worktree with an existing HEAD in one host Git process.
    /// Read from the right because the absolute Git directory can contain LF
    /// and, on Unix, bytes that are not UTF-8. Detached HEAD prints HEAD.
    pub(crate) fn worktree_head(
        &self,
        token: &Cancel,
    ) -> Result<(PathBuf, String, Option<String>, bool)> {
        let output = self.read(
            &[
                // Query the pseudo-ref HEAD itself. A tag named HEAD would
                // otherwise make --symbolic-full-name omit the branch line.
                OsStr::new("-c"),
                OsStr::new("core.warnAmbiguousRefs=false"),
                OsStr::new("rev-parse"),
                OsStr::new("--absolute-git-dir"),
                OsStr::new("--is-shallow-repository"),
                OsStr::new("HEAD"),
                OsStr::new("--symbolic-full-name"),
                OsStr::new("HEAD"),
                OsStr::new("--"),
            ],
            token,
        )?;
        let malformed = "Cannot determine worktree HEAD";
        let output = output.strip_suffix(b"\n").ok_or(malformed)?;
        let mut fields = output.rsplitn(5, |&byte| byte == b'\n');
        let mut next = || {
            let field = fields.next().ok_or(malformed)?;
            Ok::<_, &str>(field.strip_suffix(b"\r").unwrap_or(field))
        };
        if next()? != b"--" {
            return Err(malformed.into());
        }
        let branch = match std::str::from_utf8(next()?).map_err(|_| malformed)? {
            "HEAD" => None,
            name if name.starts_with("refs/heads/") => Some(name.to_owned()),
            _ => return Err("Unexpected HEAD symbolic reference".into()),
        };
        let head = std::str::from_utf8(next()?).map_err(|_| malformed)?;
        let shallow = match next()? {
            b"true" => true,
            b"false" => false,
            _ => return Err("Invalid shallow repository state".into()),
        };
        let directory = path_from_bytes(next()?)?;
        if !directory.is_absolute() || !is_oid(head) {
            return Err(malformed.into());
        }
        Ok((directory, head.to_owned(), branch, shallow))
    }
    /// Observation only. Write and recovery operations must re-resolve
    /// editor_directory with the host Git that will execute the operation.
    pub fn review_directory(&self, token: &Cancel) -> Result<PathBuf> {
        self.git_directory(ReadMode::Review, token)
    }
    fn git_directory(&self, mode: ReadMode, token: &Cancel) -> Result<PathBuf> {
        let bytes = mode.read(
            self,
            &[OsStr::new("rev-parse"), OsStr::new("--absolute-git-dir")],
            token,
        )?;
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        path_from_bytes(bytes.strip_suffix(b"\r").unwrap_or(bytes))
    }
    pub(crate) fn stash_head(&self, token: &Cancel) -> Result<Option<String>> {
        let bytes = self.read(
            &[
                OsStr::new("for-each-ref"),
                OsStr::new("--format=%(refname) %(objectname)"),
                OsStr::new("refs/stash"),
            ],
            token,
        )?;
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Some(id) = line.strip_prefix("refs/stash ") {
                if !is_oid(id) {
                    return Err("Invalid stash object identity".into());
                }
                return Ok(Some(id.into()));
            }
        }
        Ok(None)
    }
    pub(crate) fn chooser_index_children(
        &self,
        prefix: &str,
        token: &Cancel,
    ) -> Result<std::collections::BTreeSet<String>> {
        let query = if prefix.is_empty() { "." } else { prefix };
        let owned_prefix = prefix.to_owned();
        self.read_stream(
            &[
                OsStr::new("ls-files"),
                OsStr::new("--cached"),
                OsStr::new("-z"),
                OsStr::new("--"),
                OsStr::new(query),
            ],
            token,
            move |out, _| crate::path_tree::index_children(out, &owned_prefix),
        )
    }
    /// Only review callers opt in. Operations, including preflight and
    /// postcondition checks, retain their original host command.
    pub(crate) fn review_read(&self, args: &[&OsStr], token: &Cancel) -> Result<Vec<u8>> {
        #[cfg(windows)]
        if let Some(result) = wsl::query(&self.path, args, token) {
            return result?.data();
        }
        self.read(args, token)
    }
    pub(crate) fn review_text(&self, args: &[&str], token: &Cancel) -> Result<String> {
        utf8(self.review_read(&args.iter().map(OsStr::new).collect::<Vec<_>>(), token)?)
    }
    pub(crate) fn review_branch(&self, token: &Cancel) -> Result<Option<String>> {
        let args = ["symbolic-ref", "--quiet", "HEAD"];
        #[cfg(windows)]
        if let Some(result) = wsl::query(&self.path, &args.map(OsStr::new), token) {
            let reply = result?;
            if reply.code == 1 {
                return Ok(None);
            }
            return Ok(Some(utf8(reply.data()?)?.trim_end().to_owned()));
        }
        Ok(self
            .text(&args, token)
            .ok()
            .map(|s| s.trim_end().to_owned()))
    }
    pub(crate) fn review_head(&self, token: &Cancel) -> Result<Option<String>> {
        #[cfg(windows)]
        if let Some(result) = wsl::query(
            &self.path,
            &["rev-parse", "--verify", "--quiet", "HEAD"].map(OsStr::new),
            token,
        ) {
            let reply = result?;
            if reply.code == 1 {
                return Ok(None);
            }
            let head = utf8(reply.data()?)?;
            return is_oid(head.trim())
                .then(|| Some(head.trim().to_owned()))
                .ok_or_else(|| "Cannot determine current HEAD".into());
        }
        crate::commit_operation::head(self, token)
    }
    pub(crate) fn read(&self, args: &[&OsStr], token: &Cancel) -> Result<Vec<u8>> {
        self.read_stream(args, token, |out, flag| drain(out, OUTPUT_LIMIT, flag))
    }
    pub(crate) fn read_with_input(
        &self,
        args: &[&OsStr],
        input: Vec<u8>,
        token: &Cancel,
    ) -> Result<Vec<u8>> {
        if input.len() > OUTPUT_LIMIT {
            return Err("Git query input exceeds the 8 MiB limit".into());
        }
        self.read_stream_input(args, Some(input), token, |out, flag| {
            drain(out, OUTPUT_LIMIT, flag)
        })
    }
    fn read_stream<T: Send + 'static>(
        &self,
        args: &[&OsStr],
        token: &Cancel,
        consume: impl FnOnce(std::process::ChildStdout, Arc<AtomicBool>) -> std::io::Result<T>
        + Send
        + 'static,
    ) -> Result<T> {
        self.read_stream_input(args, None, token, consume)
    }
    fn read_stream_input<T: Send + 'static>(
        &self,
        args: &[&OsStr],
        input: Option<Vec<u8>>,
        token: &Cancel,
        consume: impl FnOnce(std::process::ChildStdout, Arc<AtomicBool>) -> std::io::Result<T>
        + Send
        + 'static,
    ) -> Result<T> {
        use crate::performance_trace::{Phase, Span};
        let mut trace = Span::new(
            "query",
            crate::performance_trace::command_name(args.iter().copied()),
            Some(&self.path),
        );
        trace.outcome("error");
        if token.cancelled() {
            trace.outcome("cancelled");
            return Err("Cancelled".into());
        }
        #[cfg(windows)]
        let _slot = {
            trace.phase(Phase::Queue);
            read_slots::acquire(token).ok_or_else(|| {
                trace.outcome("cancelled");
                "Cancelled".to_owned()
            })?
        };
        let mut command = self.command();
        trace.phase(Phase::Spawn);
        let mut tree = crate::process_tree::ProcessTree::spawn(
            command
                .args(args)
                .stdin(if input.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .map_err(|e| crate::git_error::start_error(e, &self.path))?;
        trace.phase(Phase::Run);
        let out = tree.child.stdout.take().unwrap();
        let err = tree.child.stderr.take().unwrap();
        let overflow = Arc::new(AtomicBool::new(false));
        let flag = overflow.clone();
        let tracing = trace.enabled();
        let stdout = thread::spawn(move || {
            let started = tracing.then(Instant::now);
            let result = consume(out, flag.clone());
            if result.is_err() {
                flag.store(true, Ordering::Relaxed);
            }
            (result, started.map(|s| s.elapsed()))
        });
        // Diagnostic chatter is not query data. Drain it to avoid blocking Git,
        // but retain only a bounded prefix; warnings must not trip stdout's cap.
        let stderr = thread::spawn(move || drain_diagnostics(err, 64 * 1024));
        let write_failed = Arc::new(AtomicBool::new(false));
        let writer = input.zip(tree.child.stdin.take()).map(|(input, mut pipe)| {
            let failed = write_failed.clone();
            thread::spawn(move || {
                let result = pipe.write_all(&input);
                if result.is_err() {
                    failed.store(true, Ordering::Release);
                }
                result
            })
        });
        let start = Instant::now();
        let mut aborted = None;
        let status = loop {
            if token.cancelled()
                || overflow.load(Ordering::Relaxed)
                || write_failed.load(Ordering::Acquire)
                || start.elapsed() > Duration::from_secs(30)
            {
                aborted = Some(if token.cancelled() {
                    "Cancelled"
                } else if overflow.load(Ordering::Relaxed) {
                    OUTPUT_OVERFLOW
                } else if write_failed.load(Ordering::Acquire) {
                    "Could not deliver Git query input"
                } else {
                    "Git timed out after 30 seconds"
                });
                let _ = tree.terminate();
                break tree.child.wait();
            }
            match tree.poll_exit(5) {
                Ok(Some(s)) => break Ok(s),
                Ok(None) => continue,
                Err(e) => {
                    let _ = tree.terminate();
                    let _ = tree.child.wait();
                    break Err(e);
                }
            }
        };
        // Git launchers/helpers can inherit the pipes; reap the entire owned tree
        // before joining readers, including when the launcher has already exited.
        trace.phase(Phase::Drain);
        let _ = tree.terminate();
        // Join both readers even if one fails; no detached pipe reader survives
        // completion or cancellation of the owning request.
        let output = stdout.join();
        let error = stderr.join();
        let input_result = writer.map(|writer| writer.join());
        if token.cancelled() {
            trace.outcome("cancelled");
            return Err("Cancelled".into());
        }
        let (output, output_time) = output.map_err(|_| "Output reader failed")?;
        trace.output_time(output_time);
        let output = output.map_err(|e| e.to_string())?;
        let error = error
            .map_err(|_| "Error reader failed")?
            .map_err(|e| e.to_string())?;
        if let Some(message) = aborted {
            trace.outcome(if message == "Git timed out after 30 seconds" {
                "timeout"
            } else if message == "Could not deliver Git query input" {
                "input-error"
            } else {
                "output-limit"
            });
            return Err(message.into());
        }
        if overflow.load(Ordering::Relaxed) {
            return Err(OUTPUT_OVERFLOW.into());
        }
        if !status.map_err(|e| e.to_string())?.success() {
            return Err(String::from_utf8_lossy(&error).trim().to_owned());
        }
        if let Some(result) = input_result {
            result
                .map_err(|_| "Git input writer failed")?
                .map_err(|e| e.to_string())?;
        }
        trace.outcome("ok");
        Ok(output)
    }
    pub(crate) fn text(&self, args: &[&str], token: &Cancel) -> Result<String> {
        utf8(self.read(&args.iter().map(OsStr::new).collect::<Vec<_>>(), token)?)
    }
    /// Complete raw author identities reachable from the supplied immutable
    /// history roots. Call with ALL log roots, not the selected branch's roots.
    /// Stream/deduplicate records rather than retaining per-commit output.
    pub fn author_catalog(
        &self,
        roots: &[String],
        token: &Cancel,
    ) -> Result<crate::authors::Catalog> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if roots.is_empty() {
            return Ok(crate::authors::Catalog::new([]));
        }
        if roots
            .iter()
            .any(|id| !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("Author catalogue requires full commit IDs".into());
        }
        let args = [
            "-c",
            "log.mailmap=false",
            "log",
            "--no-patch",
            "--no-notes",
            "--no-show-signature",
            "--encoding=UTF-8",
            "-z",
            "--format=%an%x00%ae",
        ];
        let (args, input) = history_inputs::history_args(&args, roots, None);
        self.read_stream_input(&args, input, token, |out, _| {
            crate::authors::read_catalog(out)
        })
    }
    /// GitUserRegistry uses effective Git config, not the process's author env.
    /// --default distinguishes missing values from command/read failures without
    /// swallowing cancellation, malformed config, or a missing Git executable.
    pub fn current_author(&self, token: &Cancel) -> Result<Option<Author>> {
        let value = |key| -> Result<String> {
            let output = self.text(&["config", "--null", "--default=", "--get", key], token)?;
            output
                .strip_suffix('\0')
                .map(str::to_owned)
                .ok_or_else(|| "Invalid Git configuration output".into())
        };
        let name = value("user.name")?;
        if name.is_empty() {
            return Ok(None);
        }
        Ok(Some(Author {
            name,
            email: value("user.email")?,
        }))
    }
    /// Read a bounded graph-only page from immutable root IDs. This avoids
    /// repeating ref discovery or loading hidden commits' presentation metadata.
    /// Git intentionally omits shallow parents; the snapshot boundary set still
    /// governs whether those rows may be compared against an empty tree.
    /// Position in the same date-ordered, unfiltered history as snapshot_at.
    /// Immutable full-OID roots prevent ref movement from shifting the result.
    /// Reads the entire ID stream with bounded memory; the process supervisor
    /// retains its cancellation and timeout guarantees and reaps both readers.
    pub fn commit_position(
        &self,
        roots: &[String],
        target: &str,
        token: &Cancel,
    ) -> Result<Option<usize>> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if !is_oid(target) || roots.iter().any(|id| !is_oid(id)) {
            return Err("Commit navigation requires full commit IDs".into());
        }
        if roots.is_empty() {
            return Ok(None);
        }
        // WSL review navigation uses the existing paged Log protocol. Never
        // forward an unbounded hash stream or start Windows Git on the UNC.
        #[cfg(windows)]
        if wsl::location(&self.path).is_some() {
            let mut offset = 0;
            loop {
                let page = self.topology_page(roots, offset, HISTORY_PAGE, token)?;
                if let Some(index) = page
                    .commits
                    .iter()
                    .position(|c| c.id.eq_ignore_ascii_case(target))
                {
                    return Ok(Some(offset + index));
                }
                if !page.more {
                    return Ok(None);
                }
                offset += page.commits.len();
            }
        }
        let args = [
            "log",
            "--date-order",
            "--no-patch",
            "--no-notes",
            "--no-show-signature",
            "--no-decorate",
            "--format=%H",
        ];
        let (args, input) = history_inputs::history_args(&args, roots, None);
        let target = target.to_owned();
        self.read_stream_input(&args, input, token, move |out, _| {
            crate::history_position::read_position(out, &target)
        })
    }
    pub fn topology_page(
        &self,
        roots: &[String],
        offset: usize,
        limit: usize,
        token: &Cancel,
    ) -> Result<TopologyPage> {
        self.topology_filtered_page(roots, offset, limit, None, token)
    }
    /// With a structure filter, parents reflect Git's simplified path history.
    /// Use these rows only for matching IDs; graph edges and Diff targets must
    /// come from unfiltered topology / snapshot_commits.
    pub fn topology_filtered_page(
        &self,
        roots: &[String],
        offset: usize,
        limit: usize,
        filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<TopologyPage> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if roots.iter().any(|id| !is_oid(id)) {
            return Err("Invalid history root".into());
        }
        if let Some(filter) = filter {
            filter.validate_paths()?;
        }
        if roots.is_empty() || filter.is_some_and(LogFilter::matches_no_authors) {
            return Ok(TopologyPage {
                commits: Vec::new(),
                more: false,
            });
        }
        let limit = limit.clamp(1, HISTORY_PAGE);
        let count = format!("--max-count={}", limit + 1);
        let skip = format!("--skip={offset}");
        let mut args = vec![
            "-c",
            "log.mailmap=false",
            "log",
            "--date-order",
            "--no-show-signature",
            "--no-decorate",
            "--format=%H %P",
            &count,
            &skip,
        ];
        let filter_args = filter.map(LogFilter::arguments).unwrap_or_default();
        args.extend(filter_args.iter().map(String::as_str));
        let output = utf8(self.review_history(&args, roots, filter, token)?)?;
        let mut commits = Vec::with_capacity(limit + 1);
        for line in output.lines() {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            let mut fields = line.split_whitespace();
            let id = fields.next().ok_or("Missing graph commit ID")?;
            if !is_oid(id) {
                return Err("Invalid graph commit ID".into());
            }
            let mut parents = Vec::new();
            for parent in fields {
                if token.cancelled() {
                    return Err("Cancelled".into());
                }
                if !is_oid(parent) {
                    return Err("Invalid graph parent ID".into());
                }
                parents.push(parent.to_owned());
            }
            commits.push(TopologyCommit {
                id: id.to_owned(),
                parents,
            });
            if commits.len() > limit + 1 {
                return Err("Unexpected graph page length".into());
            }
        }
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(TopologyPage { commits, more })
    }
    /// Count exactly the fixed-root query without loading commit metadata.
    pub(crate) fn count_history(
        &self,
        roots: &[String],
        filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<usize> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if roots.iter().any(|id| !is_oid(id)) {
            return Err("Invalid history root".into());
        }
        if let Some(filter) = filter {
            filter.validate_paths()?;
        }
        if roots.is_empty() || filter.is_some_and(LogFilter::matches_no_authors) {
            return Ok(0);
        }
        let filter_args = filter.map(LogFilter::arguments).unwrap_or_default();
        let mut args = vec!["-c", "log.mailmap=false", "rev-list", "--count"];
        args.extend(filter_args.iter().map(String::as_str));
        let (args, input) = history_inputs::history_args(&args, roots, filter);
        let bytes = match input {
            Some(input) => self.read_with_input(&args, input, token),
            None => self.read(&args, token),
        }?;
        utf8(bytes)?
            .trim()
            .parse()
            .map_err(|_| "Invalid history count".into())
    }

    /// Complete filtered topology in one traversal; rejects an oversized graph.
    pub(crate) fn bounded_topology(
        &self,
        roots: &[String],
        filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Vec<TopologyCommit>> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if roots.iter().any(|id| !is_oid(id)) {
            return Err("Invalid history root".into());
        }
        self.bounded_topology_revisions(roots, filter, token)
    }

    /// Full immutable comparison range, retaining real parent IDs for projection.
    pub(crate) fn bounded_range_topology(
        &self,
        excluded: &str,
        included: &str,
        filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Vec<TopologyCommit>> {
        if !is_oid(excluded) || !is_oid(included) {
            return Err("Invalid comparison revision".into());
        }
        self.bounded_topology_revisions(&[format!("{excluded}..{included}")], filter, token)
    }

    fn bounded_topology_revisions(
        &self,
        roots: &[String],
        filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Vec<TopologyCommit>> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if let Some(filter) = filter {
            filter.validate_paths()?;
        }
        if roots.is_empty() || filter.is_some_and(LogFilter::matches_no_authors) {
            return Ok(Vec::new());
        }
        let count = format!("--max-count={}", crate::topology::COMMIT_LIMIT + 1);
        let filter_args = filter.map(LogFilter::arguments).unwrap_or_default();
        let mut args = vec![
            "--literal-pathspecs",
            "-c",
            "log.mailmap=false",
            "log",
            "--date-order",
            "--no-show-signature",
            "--no-decorate",
            "--format=%H %P",
            &count,
        ];
        args.extend(filter_args.iter().map(String::as_str));
        #[cfg(windows)]
        if roots.iter().all(|id| is_oid(id)) && wsl::location(&self.path).is_some() {
            // The bridge already supplies --literal-pathspecs. Keep range
            // queries for operation previews on their existing host path.
            let bytes = self.review_history(&args[1..], roots, filter, token)?;
            return crate::topology::read(bytes.as_slice()).map_err(|e| e.to_string());
        }
        let (args, input) = history_inputs::history_args(&args, roots, filter);
        self.read_stream_input(&args, input, token, |out, _| crate::topology::read(out))
    }
    /// Branch menus need reference metadata, not a history page. Reuse the
    /// same peeling/parser rules with an explicitly empty commit selection.
    pub fn reference_snapshot(&self, token: &Cancel) -> Result<Snapshot> {
        self.snapshot_metadata(
            &self.history_inputs(token)?,
            &[],
            0,
            1,
            None,
            None,
            Some(&[]),
            token,
        )
    }

    pub fn snapshot(
        &self,
        branch: Option<&str>,
        limit: usize,
        fixed_tips: Option<&[String]>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        self.snapshot_at(branch, 0, limit, fixed_tips, token)
    }

    /// A bounded window of one fixed set of history roots. Skipping only
    /// changes returned rows; callers carry their graph frontier separately.
    pub fn snapshot_at(
        &self,
        branch: Option<&str>,
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        self.snapshot_filtered_at(branch, offset, limit, fixed_tips, None, token)
    }

    /// Query the complete reachable history, applying message filtering before
    /// pagination. Parent IDs remain real parents, including hidden commits;
    /// callers must resolve hidden ancestry before rendering a filtered graph.
    pub fn snapshot_filtered_at(
        &self,
        branch: Option<&str>,
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        text_filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        let branches = branch.into_iter().map(str::to_owned).collect::<Vec<_>>();
        self.snapshot_branches_filtered_at(&branches, offset, limit, fixed_tips, text_filter, token)
    }

    /// Branch filters form a union of reachable commits. Fixed roots keep paging stable.
    /// An empty branch list means the unfiltered set of repository roots.
    pub fn snapshot_branches_filtered_at(
        &self,
        branches: &[String],
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        text_filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        self.snapshot_branches_with_inputs(
            &self.history_inputs(token)?,
            branches,
            offset,
            limit,
            fixed_tips,
            text_filter,
            token,
        )
    }
    pub(crate) fn snapshot_branches_with_inputs(
        &self,
        inputs: &HistoryInputs,
        branches: &[String],
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        text_filter: Option<&LogFilter>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        let mut snapshot = self.snapshot_metadata(
            inputs,
            branches,
            offset,
            limit,
            fixed_tips,
            text_filter,
            None,
            token,
        )?;
        // Only this path walked the supplied tips. A --no-walk request can
        // explicitly select commits outside HEAD, even with HEAD as its root.
        // Extra tags or already merged branches need not force a second walk.
        if text_filter.is_none()
            && let Some(head) = snapshot.head_id.as_deref()
            && ((snapshot.tips.len() == 1 && snapshot.tips[0] == head)
                || crate::head_membership::all_reachable(head, &snapshot.commits))
        {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            snapshot.included_in_head = Arc::new(
                snapshot
                    .commits
                    .iter()
                    .map(|commit| commit.id.clone())
                    .collect(),
            );
        } else {
            snapshot = self.with_head_membership(snapshot, token)?;
        }
        if text_filter.is_some_and(|filter| !filter.paths.is_empty())
            && !snapshot.commits.is_empty()
        {
            let ids = snapshot
                .commits
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>();
            let original =
                self.snapshot_commits_with_inputs(inputs, &ids, &snapshot.tips, token)?;
            snapshot.commits = original.commits;
        }
        Ok(snapshot)
    }
    /// For reconstructing a graph frontier or discovering query roots only.
    /// These rows are discarded before display, so never walk HEAD for them.
    pub(crate) fn history_layout_metadata(
        &self,
        inputs: &HistoryInputs,
        branches: &[String],
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        self.snapshot_metadata(
            inputs, branches, offset, limit, fixed_tips, None, None, token,
        )
    }
    /// Read a bounded set of full commit IDs, preserving its requested order.
    pub fn snapshot_commits(
        &self,
        ids: &[String],
        roots: &[String],
        token: &Cancel,
    ) -> Result<Snapshot> {
        if ids.len() > HISTORY_MAX || ids.iter().any(|id| !is_oid(id)) {
            return Err("Invalid selected history IDs".into());
        }
        self.snapshot_commits_with_inputs(&self.history_inputs(token)?, ids, roots, token)
    }
    pub(crate) fn snapshot_commits_with_inputs(
        &self,
        inputs: &HistoryInputs,
        ids: &[String],
        roots: &[String],
        token: &Cancel,
    ) -> Result<Snapshot> {
        if ids.len() > HISTORY_MAX || ids.iter().any(|id| !is_oid(id)) {
            return Err("Invalid selected history IDs".into());
        }
        let snapshot = self.snapshot_metadata(
            inputs,
            &[],
            0,
            ids.len().max(1),
            Some(roots),
            None,
            Some(ids),
            token,
        )?;
        self.with_head_membership(snapshot, token)
    }
    pub(crate) fn selection_rows(&self, ids: &[String], token: &Cancel) -> Result<SelectionRows> {
        if ids.len() > HISTORY_MAX || ids.iter().any(|id| !is_oid(id)) {
            return Err("Invalid selected history IDs".into());
        }
        let inputs = self.history_inputs(token)?;
        let snapshot = self.snapshot_metadata(
            &inputs,
            &[],
            0,
            ids.len().max(1),
            Some(ids),
            None,
            Some(ids),
            token,
        )?;
        Ok(SelectionRows {
            commits: snapshot.commits,
            shallow: inputs.shallow,
        })
    }
    fn with_head_membership(&self, mut snapshot: Snapshot, token: &Cancel) -> Result<Snapshot> {
        snapshot.included_in_head = Arc::new(self.contained_in_head(
            snapshot.head_id.as_deref(),
            &snapshot.commits,
            token,
        )?);
        Ok(snapshot)
    }
    /// Parse shared reference/row metadata. Only history-page callers add HEAD
    /// membership; details and reference menus must not walk unrelated history.
    fn snapshot_metadata(
        &self,
        inputs: &HistoryInputs,
        selected_branches: &[String],
        offset: usize,
        limit: usize,
        fixed_tips: Option<&[String]>,
        text_filter: Option<&LogFilter>,
        selected: Option<&[String]>,
        token: &Cancel,
    ) -> Result<Snapshot> {
        if inputs.path != self.path {
            return Err("History inputs belong to another repository".into());
        }
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if let Some(filter) = text_filter {
            filter.validate_paths()?;
        }
        let refs = &inputs.refs;
        let remotes = &inputs.remotes;
        let remotes: Vec<_> = remotes.lines().collect();
        let mut upstreams = HashMap::new();
        let mut decorations: HashMap<String, Vec<RefLabel>> = HashMap::new();
        let mut branches = vec![];
        let mut tags = vec![];
        let mut tips = vec![];
        for line in refs.lines() {
            let fields = line.split('\0').collect::<Vec<_>>();
            if fields.len() != 10 {
                return Err("Invalid refs record".into());
            }
            // Included only in the refresh fingerprint. Traversing replacement
            // targets as extra roots would invent commits in the displayed Log.
            if fields[0].starts_with("refs/replace/") {
                continue;
            }
            if let (Some(local), Some(remote)) = (
                fields[0].strip_prefix("refs/heads/"),
                fields[3].strip_prefix("refs/remotes/"),
            ) {
                upstreams.insert(local.to_owned(), (remote.to_owned(), fields[4].to_owned()));
            }
            if fields[0].starts_with("refs/heads/") || fields[0].starts_with("refs/remotes/") {
                let (kind, name) = if let Some(name) = fields[0].strip_prefix("refs/heads/") {
                    (RefKind::Local, name)
                } else {
                    (
                        RefKind::Remote,
                        fields[0].strip_prefix("refs/remotes/").unwrap(),
                    )
                };
                decorations
                    .entry(fields[1].into())
                    .or_default()
                    .push(RefLabel {
                        kind,
                        name: name.into(),
                    });
                branches.push(Branch {
                    name: fields[0].into(),
                    id: fields[1].into(),
                });
            }
            // for-each-ref already supplies direct and dereferenced tag
            // targets. Fall back only if a dereferenced target is still a tag.
            // Tree/blob targets must never become history roots.
            if fields[0].starts_with("refs/tags/") {
                let id = match (fields[5], fields[6]) {
                    ("commit", _) => Some(fields[1].to_owned()),
                    ("tag", "commit") => Some(fields[2].to_owned()),
                    ("tag", "tag") => self
                        .text(
                            &[
                                "rev-parse",
                                "--verify",
                                &format!("{}^{{commit}}", fields[1]),
                            ],
                            token,
                        )
                        .ok()
                        .map(|id| id.trim().to_owned()),
                    _ => None,
                };
                if let Some(id) = id {
                    tags.push(Tag {
                        name: fields[0].into(),
                        id: id.clone(),
                    });
                    decorations.entry(id.clone()).or_default().push(RefLabel {
                        kind: RefKind::Tag,
                        name: fields[0].strip_prefix("refs/tags/").unwrap().into(),
                    });
                    tips.push(id);
                }
            } else {
                tips.push(fields[1].into());
            }
        }
        let head_id = inputs.head.clone();
        if let Some(id) = head_id.clone() {
            decorations.entry(id.clone()).or_default().push(RefLabel {
                kind: RefKind::Head,
                name: "HEAD".into(),
            });
            tips.push(id);
        }
        if !selected_branches.is_empty() && fixed_tips.is_none() {
            tips.clear();
            for name in selected_branches {
                if name == "HEAD" {
                    tips.extend(head_id.iter().cloned());
                } else {
                    tips.push(
                        branches
                            .iter()
                            .find(|b| &b.name == name)
                            .ok_or("Branch no longer exists; refresh")?
                            .id
                            .clone(),
                    );
                }
            }
        }

        if let Some(fixed) = fixed_tips {
            tips = fixed.to_vec();
        }
        tips.sort();
        tips.dedup();
        if tips.iter().any(|s| !is_oid(s)) {
            return Err("Invalid history root".into());
        }
        let (shallow, boundaries) = &inputs.shallow;
        let mut commits = vec![];
        if !tips.is_empty() && !text_filter.is_some_and(LogFilter::matches_no_authors) {
            let count = format!("--max-count={}", limit.clamp(1, HISTORY_MAX) + 1);
            let skip = format!("--skip={offset}");
            let mut args = vec![
                "-c",
                "log.mailmap=false",
                "log",
                // Rebased's default Normal graph uses date order while
                // keeping children before parents (IntelliSort is separate).
                "--date-order",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--date=iso-strict",
                "-z",
                &count,
                &skip,
                "--format=%H%x00%P%x00%an%x00%ad%x00%s%x00%ct",
            ];
            let filter_args = text_filter.map(LogFilter::arguments).unwrap_or_default();
            args.extend(filter_args.iter().map(String::as_str));
            if let Some(ids) = selected {
                // Rebased GitLogUtil.collectMetadata passes explicit hashes over
                // stdin. Use the same bounded transport as a fixed-root walk.
                args.push("--no-walk=unsorted");
                // Bound even SHA-256 batches well below the 256 KiB WSL
                // request budget. Unlike a traversal, batches are independent.
                for batch in ids.chunks(2048) {
                    let read = |chunk: &[String]| self.review_history(&args, chunk, None, token);
                    match read(batch) {
                        // Very long subjects may still need the old chunk budget.
                        Err(e)
                            if e == OUTPUT_OVERFLOW && batch.len() > 64 && !token.cancelled() =>
                        {
                            for chunk in batch.chunks(64) {
                                commits.extend(parse_history(&utf8(read(chunk)?)?)?);
                            }
                        }
                        result => commits.extend(parse_history(&utf8(result?)?)?),
                    }
                }
                let mut by_id: HashMap<_, _> =
                    commits.into_iter().map(|c| (c.id.clone(), c)).collect();
                commits = ids
                    .iter()
                    .map(|id| {
                        by_id
                            .remove(id)
                            .ok_or_else(|| "Selected commit disappeared".to_owned())
                    })
                    .collect::<Result<_>>()?;
            } else {
                commits = parse_history(&utf8(self.review_history(
                    &args,
                    &tips,
                    text_filter,
                    token,
                )?)?)?;
            }
        }

        let more = commits.len() > limit.clamp(1, HISTORY_MAX);
        commits.truncate(limit.clamp(1, HISTORY_MAX));
        let current_branch = inputs.branch.clone();
        let ref_titles = Arc::new(
            decorations
                .iter()
                .map(|(id, refs)| {
                    (
                        id.clone(),
                        crate::ref_labels::compact_title(
                            refs,
                            current_branch.as_deref(),
                            &upstreams,
                            &remotes,
                        ),
                    )
                })
                .collect(),
        );
        for commit in &mut commits {
            commit.shallow_boundary = boundaries.contains(&commit.id);
            if let Some(mut labels) = decorations.remove(&commit.id) {
                labels.sort_by(|a, b| {
                    crate::ref_labels::rank(a, current_branch.as_deref())
                        .cmp(&crate::ref_labels::rank(b, current_branch.as_deref()))
                        .then_with(|| crate::natural_order::compare(&a.name, &b.name))
                });
                commit.refs = labels;
            }
        }
        Ok(Snapshot {
            head_id,
            included_in_head: Arc::default(),
            current_branch,
            ref_titles,
            tracked_branches: Arc::new(
                upstreams
                    .into_iter()
                    .map(|(local, (remote, _))| (format!("refs/heads/{local}"), remote))
                    .collect(),
            ),
            commits,
            branches,
            tags,
            tips,
            more,
            shallow: *shallow,
        })
    }
    /// One streaming walk, not repeated --skip queries through all of HEAD.
    /// A displayed commit from an unmerged branch may never be found.
    fn contained_in_head(
        &self,
        head: Option<&str>,
        commits: &[Commit],
        token: &Cancel,
    ) -> Result<HashSet<String>> {
        let Some(head) = head else {
            return Ok(HashSet::new());
        };
        if commits.is_empty() {
            return Ok(HashSet::new());
        }
        if !is_oid(head) {
            return Err("Invalid history root".into());
        }
        #[cfg(windows)]
        if let Some(result) = wsl::membership(&self.path, head, commits, token) {
            return result;
        }
        let remaining = commits.iter().map(|c| c.id.clone()).collect();
        let query = token.clone();
        self.read_stream(
            &[OsStr::new("rev-list"), OsStr::new(head), OsStr::new("--")],
            token,
            move |out, _| crate::head_membership::read(out, remaining, &query),
        )
    }
    /// Fresh remote ancestry for history-editing policy. Unlike Pull inventory,
    /// this needs neither the current branch nor its configured upstream.
    /// Keep full ref identity until parsed: local "origin/main" is not remote.
    pub(crate) fn remote_branches_containing(
        &self,
        id: &str,
        token: &Cancel,
    ) -> Result<Vec<crate::pull::Target>> {
        if !is_oid(id) {
            return Err("Invalid commit ID".into());
        }
        let remotes = self
            .fetch_specs(token)?
            .into_iter()
            .map(|s| s.remote().to_owned())
            .collect::<Vec<_>>();
        let args = [
            "for-each-ref",
            "--contains",
            id,
            "--format=%(refname)%09%(symref)",
            "refs/remotes/",
        ];
        let output = self.read_stream(
            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
            token,
            |out, flag| drain(out, 1024 * 1024, flag),
        )?;
        let output = utf8(output)?;
        let mut branches = Vec::new();
        for record in output.lines() {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            let (name, symref) = record
                .split_once('\t')
                .ok_or("Malformed remote branch record")?;
            if !symref.is_empty() {
                continue;
            }
            if let Some(target) = crate::pull::parse_remote_ref(name, &remotes) {
                branches.push(target);
            }
        }
        Ok(branches)
    }
    /// Branches whose tips contain this immutable commit, independent of the
    /// loaded history window. Only query the selected commit; retain no cache.
    /// HEAD is included when reachable, matching Rebased's graph-backed list.
    pub fn containing_branches(&self, id: &str, token: &Cancel) -> Result<Vec<String>> {
        self.branch_membership(id, token)
            .map(|membership| membership.names)
    }

    pub fn branch_membership(
        &self,
        id: &str,
        token: &Cancel,
    ) -> Result<crate::published_commits::Membership> {
        self.membership_with(id, ReadMode::Host, token)
    }
    pub fn review_membership(
        &self,
        id: &str,
        token: &Cancel,
    ) -> Result<crate::published_commits::Membership> {
        self.membership_with(id, ReadMode::Review, token)
    }
    fn membership_with(
        &self,
        id: &str,
        mode: ReadMode,
        token: &Cancel,
    ) -> Result<crate::published_commits::Membership> {
        if !is_oid(id) {
            return Err("Invalid commit ID".into());
        }
        let args = [
            "branch",
            "--all",
            "--no-color",
            "--no-column",
            "--contains",
            id,
            "--format=%(HEAD)%00%(refname)%00%(symref)",
        ];
        let args = args.map(OsStr::new);
        let host = || self.read_stream(&args, token, |out, flag| drain(out, 1024 * 1024, flag));
        let output = match mode {
            #[cfg(windows)]
            ReadMode::Review => match wsl::query(&self.path, &args, token) {
                Some(reply) => reply?.data()?,
                None => host()?,
            },
            _ => host()?,
        };
        let output = utf8(output)?;
        let mut branches = Vec::new();
        let mut head = false;
        let mut remote_refs = Vec::new();
        for record in output.lines() {
            let fields: Vec<_> = record.split('\0').collect();
            if fields.len() != 3 || !matches!(fields[0], " " | "*") {
                return Err("Invalid containing branches record".into());
            }
            let current = fields[0] == "*";
            head |= current;
            let (rank, name) = if let Some(name) = fields[1].strip_prefix("refs/heads/") {
                (
                    if current {
                        1
                    } else if matches!(name, "main" | "master") {
                        2
                    } else {
                        4
                    },
                    name,
                )
            } else if let Some(name) = fields[1].strip_prefix("refs/remotes/") {
                if !fields[2].is_empty() {
                    continue;
                }
                remote_refs.push(fields[1].to_owned());
                (
                    if matches!(name, "origin/main" | "origin/master") {
                        3
                    } else {
                        5
                    },
                    name,
                )
            } else if current {
                // `git branch` emits a synthetic current entry for detached HEAD.
                continue;
            } else {
                return Err("Unexpected containing branch reference".into());
            };
            branches.push((rank, name.to_owned()));
        }
        branches.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| crate::natural_order::compare(&a.1, &b.1))
        });
        let mut names = Vec::with_capacity(branches.len() + usize::from(head));
        if head {
            names.push("HEAD".into());
        }
        names.extend(branches.into_iter().map(|(_, name)| name));
        Ok(crate::published_commits::Membership { names, remote_refs })
    }

    pub(crate) fn shallow_boundaries(&self, token: &Cancel) -> Result<(bool, HashSet<String>)> {
        let shallow = self.text(&["rev-parse", "--is-shallow-repository"], token)?;
        self.boundaries(shallow.trim() == "true", ReadMode::Host, token)
    }
    pub(crate) fn review_boundaries(&self, token: &Cancel) -> Result<(bool, HashSet<String>)> {
        self.boundaries(self.review_is_shallow(token)?, ReadMode::Review, token)
    }
    pub(crate) fn boundaries(
        &self,
        shallow: bool,
        mode: ReadMode,
        token: &Cancel,
    ) -> Result<(bool, HashSet<String>)> {
        // Git hides parents of shallow commits in log output. Keep the explicit
        // boundary IDs so those rows cannot be mistaken for genuine roots.
        let mut boundaries = HashSet::new();
        if shallow {
            let path = match mode {
                ReadMode::Host => self.text(&["rev-parse", "--git-path", "shallow"], token)?,
                ReadMode::Review => self.review_text(
                    &[
                        "rev-parse",
                        "--path-format=absolute",
                        "--git-path",
                        "shallow",
                    ],
                    token,
                )?,
            };
            let mut bytes = Vec::new();
            std::fs::File::open(self.path.join(path.trim_end()))
                .map_err(|e| format!("Cannot read shallow boundaries: {e}"))?
                .take(OUTPUT_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("Cannot read shallow boundaries: {e}"))?;
            if bytes.len() > OUTPUT_LIMIT {
                return Err("Shallow boundary list exceeds the read limit".into());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| "Invalid shallow boundary list")?;
            for id in text.lines() {
                if !is_oid(id) {
                    return Err("Invalid shallow boundary ID".into());
                }
                boundaries.insert(id.to_owned());
            }
        }
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        Ok((shallow, boundaries))
    }

    /// Push uses GitCommitRequirements.DEFAULT: root changes, rename detection,
    /// and combined merge statuses, rather than the Log's first-parent details.
    pub fn push_commit_changes(
        &self,
        commit: &Commit,
        token: &Cancel,
    ) -> Result<Vec<crate::combined_changes::Change>> {
        if !is_oid(&commit.id) || commit.parents.iter().any(|p| !is_oid(p)) {
            return Err("Invalid commit ID".into());
        }
        if commit.shallow_boundary {
            return Err("Push preview is unavailable at shallow history boundary".into());
        }
        let bytes = self.read(
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "-r",
                "-c",
                "--name-status",
                "-z",
                "--find-renames",
                "--ignore-submodules=none",
                "--no-ext-diff",
                "--no-textconv",
                &commit.id,
                "--",
            ]
            .map(OsStr::new),
            token,
        )?;
        push_changes::parse(commit, &bytes)
    }

    /// Log details use per-parent diffs and VcsStatusMerger, not Push's -c parser.
    pub fn log_commit_changes(
        &self,
        commit: &Commit,
        token: &Cancel,
    ) -> Result<Vec<crate::combined_changes::Change>> {
        if !is_oid(&commit.id) || commit.parents.iter().any(|p| !is_oid(p)) {
            return Err("Invalid commit ID".into());
        }
        if commit.shallow_boundary {
            return Err("Log preview is unavailable at shallow history boundary".into());
        }
        let mut groups = Vec::new();
        let mut count = 0usize;
        for parent in if commit.parents.is_empty() {
            vec![None]
        } else {
            commit.parents.iter().map(Some).collect()
        } {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            let mut args = vec![
                "diff-tree",
                "--no-commit-id",
                "-r",
                "--name-status",
                "-z",
                "--find-renames",
                "--ignore-submodules=none",
                "--no-ext-diff",
                "--no-textconv",
            ];
            if let Some(parent) = parent {
                args.push(parent);
            } else {
                args.push("--root");
            }
            args.extend([commit.id.as_str(), "--"]);
            let files = parse_names(
                &self.review_read(&args.iter().map(OsStr::new).collect::<Vec<_>>(), token)?,
            )?;
            if files.len() > crate::combined_changes::MAX_INPUT_CHANGES.saturating_sub(count) {
                return Err("Log preview exceeds the change limit".into());
            }
            count += files.len();
            groups.push(files);
        }
        let files = crate::log_changes::merge_parents(&groups)?;
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        files
            .iter()
            .map(|file| {
                crate::combined_changes::from_file(
                    file,
                    &commit.id,
                    commit.parents.first().map(String::as_str),
                )
            })
            .collect()
    }

    /// Read commit text only. `files` is intentionally unloaded, not an empty diff.
    pub fn commit_metadata(&self, commit: &Commit, token: &Cancel) -> Result<Details> {
        self.metadata_with(commit, ReadMode::Host, token)
    }
    fn metadata_with(&self, commit: &Commit, mode: ReadMode, token: &Cancel) -> Result<Details> {
        if !is_oid(&commit.id) {
            return Err("Invalid commit ID".into());
        }
        let details = mode.text(
            self,
            &[
                "show",
                "--no-patch",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--format=%an <%ae>%x00%aI%x00%cn <%ce>%x00%cI%x00%B",
                &commit.id,
                "--",
            ],
            token,
        )?;
        let mut fields = details.splitn(5, '\0');
        let author = fields.next().unwrap_or_default().to_owned();
        let authored = fields.next().ok_or("Missing author date")?.to_owned();
        let committer = fields.next().ok_or("Missing committer")?.to_owned();
        let committed = fields.next().ok_or("Missing commit date")?.to_owned();
        let message = fields.next().ok_or("Missing commit message")?.to_owned();
        Ok(Details {
            message,
            author,
            authored,
            committer,
            committed,
            base: if commit.shallow_boundary {
                "Unavailable at shallow history boundary".into()
            } else {
                commit
                    .parents
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Empty tree".into())
            },
            files: Vec::new(),
        })
    }

    pub fn details(&self, commit: &Commit, token: &Cancel) -> Result<Details> {
        self.details_with(commit, ReadMode::Host, token)
    }
    pub fn review_details(&self, commit: &Commit, token: &Cancel) -> Result<Details> {
        self.details_with(commit, ReadMode::Review, token)
    }
    fn details_with(&self, commit: &Commit, mode: ReadMode, token: &Cancel) -> Result<Details> {
        let mut details = self.metadata_with(commit, mode, token)?;
        if commit.shallow_boundary {
            return Ok(details);
        }
        let base = commit.parents.first().cloned().unwrap_or_default();
        let args = if base.is_empty() {
            vec![
                "diff-tree",
                "--root",
                "--no-commit-id",
                "-r",
                "--name-status",
                "--ignore-submodules=none",
                "-z",
                "--find-renames",
                &commit.id,
                "--",
            ]
        } else {
            vec![
                "diff",
                "--name-status",
                "--ignore-submodules=none",
                "-z",
                "--find-renames",
                &base,
                &commit.id,
                "--",
            ]
        };
        let files = parse_names(&mode.read(
            self,
            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
            token,
        )?)?;
        details.files = files;
        Ok(details)
    }
    /// GitMergeUpdater.isSaveNeeded / GitUtil.getPathsDiffBetweenRefs.
    /// Read-only, after fetch. Failures conservatively require saving, except
    /// cancellation; the actual save/operation still validates repository state.
    pub fn merge_update_save_needed(
        &self,
        target: &crate::pull::Target,
        token: &Cancel,
    ) -> Result<bool> {
        let inspect = || -> Result<bool> {
            let targets = self.pull_targets(token)?;
            let branch = targets
                .current_branch
                .as_ref()
                .ok_or("Merge update requires an attached branch")?;
            if !targets.contains(&target.remote, &target.branch) {
                return Err("Merge update target disappeared".into());
            }
            let staged = self.read(
                &[
                    OsStr::new("diff"),
                    OsStr::new("--cached"),
                    OsStr::new("--name-only"),
                    OsStr::new("--no-renames"),
                    OsStr::new("-z"),
                    OsStr::new("--"),
                ],
                token,
            )?;
            if !staged.is_empty() {
                return Ok(true);
            }
            // Untracked files are not part of ChangeListManager affected paths;
            // avoid enumerating them merely to decide whether to save tracked work.
            let local = parse_status(&self.read(
                &[
                    OsStr::new("status"),
                    OsStr::new("--porcelain=v1"),
                    OsStr::new("-z"),
                    OsStr::new("--untracked-files=no"),
                    OsStr::new("--ignore-submodules=none"),
                ],
                token,
            )?)?;
            let changed: Vec<_> = local
                .iter()
                .filter(|change| change.area != Area::Untracked)
                .flat_map(|change| std::iter::once(&change.path).chain(change.old_path.iter()))
                .collect();
            if changed.is_empty() {
                return Ok(false);
            }
            let range = format!(
                "refs/heads/{branch}..refs/remotes/{}/{}",
                target.remote, target.branch
            );
            let bytes = self.read(
                &[
                    OsStr::new("diff"),
                    OsStr::new("--no-ext-diff"),
                    OsStr::new("--no-textconv"),
                    OsStr::new("--name-only"),
                    OsStr::new("-z"),
                    OsStr::new(&range),
                    OsStr::new("--"),
                ],
                token,
            )?;
            if !bytes.is_empty() && !bytes.ends_with(&[0]) {
                return Err("Incomplete changed-path record".into());
            }
            for raw in bytes.split(|b| *b == 0).filter(|s| !s.is_empty()) {
                let remote = path_from_bytes(raw)?;
                if changed.iter().any(|local| {
                    #[cfg(windows)]
                    {
                        local.to_string_lossy().to_lowercase()
                            == remote.to_string_lossy().to_lowercase()
                    }
                    #[cfg(not(windows))]
                    {
                        **local == remote
                    }
                }) {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let decision = inspect();
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        Ok(decision.unwrap_or(true))
    }
    /// GitRebaseOverMergeProblem: only merge commits with combined changes in
    /// base..HEAD trigger the warning. A merge node alone is insufficient.
    /// Read failures remain unknown; callers must not treat them as proof of safety.
    pub fn rebase_over_merge_problem(
        &self,
        target: &crate::pull::Target,
        token: &Cancel,
    ) -> Result<bool> {
        let known = self.pull_targets(token)?;
        if known.current_branch.is_none() || !known.contains(&target.remote, &target.branch) {
            return Err("Rebase requires an attached branch and an existing remote branch".into());
        }
        let reference = format!(
            "refs/remotes/{}/{}^{{commit}}",
            target.remote, target.branch
        );
        let base = self.text(&["rev-parse", "--verify", &reference], token)?;
        let head = self.text(&["rev-parse", "--verify", "HEAD^{commit}"], token)?;
        let range = format!("{}..{}", base.trim(), head.trim());
        // GitCommitRequirements.DEFAULT = -M -c. No commit messages or headers
        // are needed for the existence query; NUL output keeps path bytes opaque.
        let bytes = self.read(
            &[
                OsStr::new("log"),
                OsStr::new("--format="),
                OsStr::new("--name-only"),
                OsStr::new("-z"),
                OsStr::new("-c"),
                OsStr::new("-M"),
                OsStr::new("--no-ext-diff"),
                OsStr::new("--no-textconv"),
                OsStr::new("--merges"),
                OsStr::new(&range),
                OsStr::new("--"),
            ],
            token,
        )?;
        Ok(!bytes.is_empty())
    }

    /// Tracked changes only: Rebase updater save/fast-forward decision excludes untracked files.
    pub fn has_tracked_changes(&self, token: &Cancel) -> Result<bool> {
        let bytes = self.read(
            &[
                OsStr::new("status"),
                OsStr::new("--porcelain=v1"),
                OsStr::new("-z"),
                OsStr::new("--untracked-files=no"),
                OsStr::new("--ignore-submodules=none"),
            ],
            token,
        )?;
        Ok(!parse_status(&bytes)?.is_empty())
    }

    pub fn local_changes(&self, token: &Cancel) -> Result<Vec<Change>> {
        self.status_with(ReadMode::Host, token)
    }
    pub(crate) fn status_with(&self, mode: ReadMode, token: &Cancel) -> Result<Vec<Change>> {
        let bytes = mode.read(
            self,
            &[
                OsStr::new("status"),
                OsStr::new("--porcelain=v1"),
                OsStr::new("-z"),
                OsStr::new("--untracked-files=all"),
                OsStr::new("--ignore-submodules=none"),
            ],
            token,
        )?;
        parse_status(&bytes)
    }
    pub(crate) fn local_changes_in(
        &self,
        scope: &crate::changes_scope::Scope,
        token: &Cancel,
    ) -> Result<Vec<Change>> {
        let Some(paths) = scope.query_paths() else {
            return self.status_with(ReadMode::Review, token);
        };
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if paths.is_empty() {
            return Ok(vec![]);
        }
        // Match Windows ASCII spelling aliases both in Git and when reconciling
        // the old snapshot. Per-path literal magic keeps brackets and wildcards
        // literal; global --literal-pathspecs cannot be combined with icase.
        #[cfg(windows)]
        let query_paths: Vec<std::ffi::OsString> = paths
            .iter()
            .map(|path| {
                let mut value = std::ffi::OsString::from(":(icase,literal)");
                value.push(path);
                value
            })
            .collect();
        let mut args = vec![
            #[cfg(not(windows))]
            OsStr::new("--literal-pathspecs"),
            #[cfg(windows)]
            OsStr::new("--no-literal-pathspecs"),
            OsStr::new("status"),
            OsStr::new("--porcelain=v1"),
            OsStr::new("-z"),
            OsStr::new("--untracked-files=all"),
            OsStr::new("--ignore-submodules=none"),
            OsStr::new("--"),
        ];
        #[cfg(not(windows))]
        args.extend(paths.iter().map(|path| path.as_os_str()));
        #[cfg(windows)]
        args.extend(query_paths.iter().map(|path| path.as_os_str()));
        parse_status(&self.review_read(&args, token)?)
    }
    fn working_tree_base(&self, token: &Cancel) -> Result<String> {
        match self.review_head(token)? {
            Some(head) => Ok(head),
            None => self.empty_tree_id(token),
        }
    }
    // Compute the repository-format empty tree without writing an object.
    fn empty_tree_id(&self, token: &Cancel) -> Result<String> {
        Ok(utf8(self.read(
            &[
                OsStr::new("hash-object"),
                OsStr::new("-t"),
                OsStr::new("tree"),
                OsStr::new("--stdin"),
            ],
            token,
        )?)?
        .trim()
        .to_owned())
    }
    /// Compare two immutable revision trees (Rebased GitChangeUtils.getDiff,
    /// two-dot semantics). Neither ancestry nor the current HEAD is implied.
    pub fn revision_changes(
        &self,
        before: &str,
        after: &str,
        paths: &[PathBuf],
        token: &Cancel,
    ) -> Result<Vec<crate::combined_changes::Change>> {
        use std::path::Component;
        if !is_oid(before) || !is_oid(after) {
            return Err("Version comparison requires full commit IDs".into());
        }
        if paths.len() > 10_000
            || paths.iter().any(|p| {
                p.as_os_str().is_empty()
                    || p.components()
                        .any(|part| !matches!(part, Component::Normal(_)))
            })
        {
            return Err("Invalid comparison path filter".into());
        }
        let mut args = vec![
            OsStr::new("--literal-pathspecs"),
            OsStr::new("diff"),
            OsStr::new("--name-status"),
            OsStr::new("-z"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--find-renames"),
            OsStr::new("--ignore-submodules=none"),
            OsStr::new(before),
            OsStr::new(after),
            OsStr::new("--"),
        ];
        args.extend(paths.iter().map(|p| p.as_os_str()));
        let changes = parse_names(&self.read(&args, token)?)?;
        if changes.len() > 100_000 {
            return Err("Version comparison exceeds the file limit".into());
        }
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        changes
            .iter()
            .map(|change| crate::combined_changes::from_file(change, after, Some(before)))
            .collect()
    }

    /// Net tracked changes, including staged and unstaged edits, with no index writes.
    /// Unversioned files and conflicts are obtained separately from local_changes.
    pub fn working_tree_changes(&self, token: &Cancel) -> Result<Vec<WorkingTreeChange>> {
        let base = self.working_tree_base(token)?;
        let bytes = self.review_read(
            &[
                OsStr::new("diff"),
                OsStr::new("--name-status"),
                OsStr::new("-z"),
                OsStr::new("--no-ext-diff"),
                OsStr::new("--no-textconv"),
                OsStr::new("--find-renames"),
                OsStr::new("--ignore-submodules=none"),
                OsStr::new(&base),
                OsStr::new("--"),
            ],
            token,
        )?;
        if self.working_tree_base(token)? != base {
            return Err("HEAD changed; refresh local changes".into());
        }
        Ok(parse_names(&bytes)?
            .into_iter()
            .map(|c| WorkingTreeChange {
                path: c.path,
                old_path: c.old_path,
                status: c.status,
            })
            .collect())
    }
    /// Status collector only needs a net comparison for paths modified in both
    /// index and worktree. Caller owns the before/after HEAD consistency check.
    pub(crate) fn working_tree_changes_for(
        &self,
        mode: ReadMode,
        base: &str,
        paths: &[PathBuf],
        token: &Cancel,
    ) -> Result<Vec<WorkingTreeChange>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut changes = Vec::new();
        // Keep Windows command lines bounded; each literal path is queried once.
        for batch in paths.chunks(32) {
            let mut args = vec![
                OsStr::new("diff"),
                OsStr::new("--name-status"),
                OsStr::new("-z"),
                OsStr::new("--no-ext-diff"),
                OsStr::new("--no-textconv"),
                OsStr::new("--no-renames"),
                OsStr::new("--ignore-submodules=none"),
                OsStr::new(base),
                OsStr::new("--"),
            ];
            args.extend(batch.iter().map(|p| p.as_os_str()));
            changes.extend(
                parse_names(&mode.read(self, &args, token)?)?
                    .into_iter()
                    .map(|c| WorkingTreeChange {
                        path: c.path,
                        old_path: c.old_path,
                        status: c.status,
                    }),
            );
        }
        Ok(changes)
    }
    pub fn working_tree_patch(
        &self,
        change: &WorkingTreeChange,
        full: bool,
        token: &Cancel,
    ) -> Result<String> {
        if change.status.starts_with('U') {
            return Err("Resolve conflicts before reviewing this change".into());
        }
        let c = Change {
            path: change.path.clone(),
            old_path: change.old_path.clone(),
            status: change.status.clone(),
            area: Area::Unstaged,
        };
        self.patch_context(None, &c, full, true, token)
    }
    pub fn patch(
        &self,
        commit: Option<&Commit>,
        change: &Change,
        token: &Cancel,
    ) -> Result<String> {
        self.patch_context(
            commit,
            change,
            false,
            change.area == Area::WorkingTree,
            token,
        )
    }
    /// Full-file context for the editor-tab viewer, with the same output bound.
    pub fn full_patch(
        &self,
        commit: Option<&Commit>,
        change: &Change,
        token: &Cancel,
    ) -> Result<String> {
        self.patch_context(
            commit,
            change,
            true,
            change.area == Area::WorkingTree,
            token,
        )
    }
    fn patch_context(
        &self,
        commit: Option<&Commit>,
        change: &Change,
        full: bool,
        whole_worktree: bool,
        token: &Cancel,
    ) -> Result<String> {
        let context = if full {
            "--unified=2147483647"
        } else {
            "--unified=20"
        };
        if commit.is_some_and(|c| c.shallow_boundary) {
            return Err("Parent history is unavailable at this shallow boundary. Deepen the clone with your Git tool, then refresh.".into());
        }
        if change.area == Area::Conflict {
            return Err("Unmerged index entry. Resolve with your Git tool, then refresh. This viewer does not modify conflicts.".into());
        }
        if change.area == Area::Untracked {
            let mut path = self.path.clone();
            if change.path.as_os_str().is_empty() {
                return Err("Invalid untracked file path; refresh".into());
            }
            for component in change.path.components() {
                if token.cancelled() {
                    return Err("Cancelled".into());
                }
                let std::path::Component::Normal(name) = component else {
                    return Err(
                        "Untracked file path must stay inside the repository; refresh".into(),
                    );
                };
                path.push(name);
                let metadata = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
                let linked = metadata.file_type().is_symlink();
                #[cfg(windows)]
                let linked = {
                    use std::os::windows::fs::MetadataExt;
                    // Junctions and other reparse points may not be reported
                    // as symlinks. Do not traverse them for a text preview.
                    linked || metadata.file_attributes() & 0x400 != 0
                };
                if linked {
                    return Err("Untracked preview does not follow linked files or directories; refresh after checking the path".into());
                }
            }
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("Only regular untracked files can be previewed".into());
            }
            if meta.len() > 5 * 1024 * 1024 {
                return Err("File exceeds the 5 MiB preview limit".into());
            }
            let mut bytes = vec![];
            std::fs::File::open(path)
                .map_err(|e| e.to_string())?
                .take(5 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 5 * 1024 * 1024 {
                return Err("File grew beyond the preview limit; refresh".into());
            }
            if bytes.contains(&0) {
                return Err("Binary file — text preview unavailable".into());
            }
            return utf8(bytes);
        }
        let working_base = if whole_worktree {
            Some(self.working_tree_base(token)?)
        } else {
            None
        };
        let commit_base = if change.area == Area::Commit {
            let commit = commit.ok_or("Select a commit")?;
            if !is_oid(&commit.id) || commit.parents.iter().any(|id| !is_oid(id)) {
                return Err("Invalid commit ID".into());
            }
            Some(match commit.parents.first() {
                Some(parent) => parent.clone(),
                None => self.empty_tree_id(token)?,
            })
        } else {
            None
        };
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--find-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            context,
            "--submodule=short",
            "--ignore-submodules=none",
        ];
        if let Some(base) = &commit_base {
            // The displayed comparison owns its parent. `show` would resolve
            // a different parent after replace/graft interpretation changes.
            args.push(base);
            args.push(&commit.unwrap().id);
        } else if change.area == Area::Staged {
            args.push("--cached");
        }
        if let Some(base) = &working_base {
            args.push(base);
        }
        args.push("--");
        let mut args = args.iter().map(OsStr::new).collect::<Vec<_>>();
        args.push(change.path.as_os_str());
        if let Some(old) = &change.old_path {
            args.push(old.as_os_str());
        }
        let mut patch = utf8(self.review_read(&args, token)?)?;
        // Git omits text for identical blobs (rename or executable-bit change).
        // The editor still needs both complete sides, as Rebased revision content does.
        let metadata_only = !patch
            .lines()
            .any(|l| l.starts_with("@@") || l.starts_with("index ") || l.starts_with("Binary "))
            && (patch.lines().any(|l| l == "similarity index 100%")
                || patch.lines().any(|l| l.starts_with("old mode 100")));
        if full && metadata_only {
            let mut spec = std::ffi::OsString::from(
                working_base
                    .as_deref()
                    .unwrap_or_else(|| commit.map(|c| c.id.as_str()).unwrap_or("")),
            );
            spec.push(":");
            spec.push(if whole_worktree {
                change.old_path.as_ref().unwrap_or(&change.path)
            } else {
                &change.path
            });
            // cat-file requires a blob: never interpret trees or gitlinks as text.
            let bytes =
                self.review_read(&[OsStr::new("cat-file"), OsStr::new("blob"), &spec], token)?;
            if bytes.contains(&0) {
                return Err("Binary file — text preview unavailable".into());
            }
            let content = utf8(bytes)?;
            if !content.is_empty() {
                let count = content.split_inclusive('\n').count();
                let required = patch
                    .len()
                    .saturating_add(content.len())
                    .saturating_add(count)
                    .saturating_add(1024);
                if required > OUTPUT_LIMIT {
                    return Err("Full file exceeds the preview output limit".into());
                }
                fn quoted(prefix: &str, path: &std::path::Path) -> Result<String> {
                    let path = path.to_str().ok_or("File path is not UTF-8")?;
                    let mut out = format!("\"{prefix}");
                    for b in path.bytes() {
                        match b {
                            b'"' | b'\\' => {
                                out.push('\\');
                                out.push(b as char);
                            }
                            32..=126 => out.push(b as char),
                            _ => out.push_str(&format!("\\{b:03o}")),
                        }
                    }
                    out.push('"');
                    Ok(out)
                }
                patch.push_str(&format!(
                    "--- {}\n+++ {}\n@@ -1,{count} +1,{count} @@\n",
                    quoted("a/", change.old_path.as_deref().unwrap_or(&change.path))?,
                    quoted("b/", &change.path)?
                ));
                for line in content.split_inclusive('\n') {
                    if token.cancelled() {
                        return Err("Cancelled".into());
                    }
                    patch.push(' ');
                    patch.push_str(line);
                }
                if !content.ends_with('\n') {
                    patch.push_str("\n\\ No newline at end of file\n");
                }
            }
        }
        if let Some(base) = working_base {
            if self.working_tree_base(token)? != base {
                return Err("HEAD changed; refresh local changes".into());
            }
        }
        Ok(patch)
    }
}
pub(crate) fn parse_history(output: &str) -> Result<Vec<Commit>> {
    if output.is_empty() {
        return Ok(vec![]);
    }
    let fields = output
        .strip_suffix('\0')
        .unwrap_or(output)
        .split('\0')
        .collect::<Vec<_>>();
    if fields.len() % 6 != 0 {
        return Err("Incomplete Git history record".into());
    }
    fields
        .chunks_exact(6)
        .map(|f| {
            let parents = f[1]
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !is_oid(f[0]) || parents.iter().any(|p| !is_oid(p)) {
                return Err("Invalid object ID".into());
            }
            Ok(Commit {
                id: f[0].into(),
                parents,
                author: f[2].into(),
                date: f[3].into(),
                subject: f[4].into(),
                refs: Vec::new(),
                shallow_boundary: false,
                committer_timestamp: f[5]
                    .parse()
                    .map_err(|_| "Invalid commit timestamp".to_owned())?,
            })
        })
        .collect()
}
pub(crate) fn parse_names(bytes: &[u8]) -> Result<Vec<Change>> {
    let mut fields = bytes.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut result = vec![];
    while let Some(status) = fields.next() {
        let status = String::from_utf8_lossy(status).into_owned();
        let first = path_from_bytes(fields.next().ok_or("Missing file path")?)?;
        let (path, old_path) = if status.starts_with(['R', 'C']) {
            (
                path_from_bytes(fields.next().ok_or("Missing renamed path")?)?,
                Some(first),
            )
        } else {
            (first, None)
        };
        result.push(Change {
            path,
            old_path,
            status,
            area: Area::Commit,
        });
    }
    Ok(result)
}
fn parse_status(bytes: &[u8]) -> Result<Vec<Change>> {
    let mut fields = bytes.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut result = vec![];
    while let Some(record) = fields.next() {
        if record.len() < 4 || record[2] != b' ' {
            return Err("Invalid status record".into());
        }
        let xy = &record[..2];
        let path = path_from_bytes(&record[3..])?;
        let old_path = if xy.contains(&b'R') || xy.contains(&b'C') {
            Some(path_from_bytes(
                fields.next().ok_or("Missing rename source")?,
            )?)
        } else {
            None
        };
        let area = if xy == b"??" {
            Some(Area::Untracked)
        } else if xy.contains(&b'U') || xy == b"AA" || xy == b"DD" {
            Some(Area::Conflict)
        } else {
            None
        };
        if let Some(area) = area {
            result.push(Change {
                path,
                old_path,
                status: String::from_utf8_lossy(xy).into(),
                area,
            });
        } else {
            for (i, area) in [(0, Area::Staged), (1, Area::Unstaged)] {
                if xy[i] != b' ' {
                    result.push(Change {
                        path: path.clone(),
                        old_path: old_path.clone(),
                        status: (xy[i] as char).to_string(),
                        area,
                    });
                }
            }
        }
    }
    sort_status(&mut result);
    Ok(result)
}

pub(crate) fn sort_status(result: &mut [Change]) {
    result.sort_by_key(|f| {
        (
            match f.area {
                Area::Conflict => 0,
                Area::Unstaged => 1,
                Area::Staged => 2,
                _ => 3,
            },
            f.path.clone(),
        )
    });
}

fn drain_diagnostics(mut pipe: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut result = Vec::new();
    let mut truncated = false;
    let mut buffer = [0; 8192];
    loop {
        let n = pipe.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let keep = n.min(limit.saturating_sub(result.len()));
        result.extend_from_slice(&buffer[..keep]);
        truncated |= keep < n;
    }
    if truncated {
        result.extend_from_slice(b"\n[Git diagnostics truncated]\n");
    }
    Ok(result)
}

fn drain(mut pipe: impl Read, limit: usize, overflow: Arc<AtomicBool>) -> std::io::Result<Vec<u8>> {
    let mut result = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let n = pipe.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if result.len() + n > limit {
            overflow.store(true, Ordering::Relaxed);
            break;
        }
        result.extend_from_slice(&buf[..n]);
    }
    Ok(result)
}

#[cfg(all(test, unix))]
mod output_tests {
    use super::*;

    #[test]
    fn verbose_stderr_does_not_claim_eight_mib_stdout_overflow() {
        let repo = Repository::new(std::env::temp_dir());
        let output = repo.text(
            &[
                "-c",
                "alias.plico-output-test=!head -c 70000 /dev/zero >&2; printf ok",
                "plico-output-test",
            ],
            &Cancel::default(),
        );
        assert_eq!(output.unwrap(), "ok");
    }

    #[test]
    fn failed_command_keeps_bounded_diagnostics() {
        let repo = Repository::new(std::env::temp_dir());
        let error = repo.text(&["-c", "alias.plico-output-test=!printf actual-error >&2; head -c 70000 /dev/zero >&2; exit 1", "plico-output-test"], &Cancel::default()).unwrap_err();
        assert!(error.starts_with("actual-error"));
        assert!(error.contains("diagnostics truncated"));
        assert!(error.len() < 66000);
    }

    #[test]
    fn excessive_stdout_still_fails() {
        let repo = Repository::new(std::env::temp_dir());
        assert!(
            repo.text(
                &[
                    "-c",
                    "alias.plico-output-test=!head -c 9000000 /dev/zero",
                    "plico-output-test"
                ],
                &Cancel::default()
            )
            .is_err()
        );
    }
}

#[cfg(all(test, unix))]
mod query_cancellation_tests {
    use super::*;
    #[test]
    fn cancelled_query_closes_descendant_pipes_promptly() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Fixture(
            std::env::temp_dir().join(format!("plico-query-cancel-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir.0).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&dir.0)
                .status()
                .unwrap()
                .success()
        );
        let repo = Repository::new(&dir.0);
        let token = Cancel::default();
        let worker_token = token.clone();
        let marker = dir.0.join("ready");
        let cancel = thread::spawn(move || {
            let start = Instant::now();
            while !marker.exists() && start.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(5));
            }
            worker_token.cancel();
        });
        let start = Instant::now();
        let result = repo.text(
            &["-c", "alias.slow=!echo ready > ready; sleep 3", "slow"],
            &token,
        );
        cancel.join().unwrap();
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "descendant kept query pipes open: {:?}",
            start.elapsed()
        );
    }
}

#[cfg(test)]
mod query_input_tests {
    use super::*;
    #[test]
    fn input_writer_is_joined_when_git_never_reads_or_exits_early() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Fixture(std::env::temp_dir().join(format!(
            "plico-query-input-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&dir.0).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&dir.0)
                .status()
                .unwrap()
                .success()
        );
        let repo = Repository::new(&dir.0);
        let token = Cancel::default();
        let worker_token = token.clone();
        let marker = dir.0.join("ready");
        let cancel = thread::spawn(move || {
            let started = Instant::now();
            while !marker.exists() && started.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(5));
            }
            let ready = marker.exists();
            worker_token.cancel();
            ready
        });
        let result = repo.read_with_input(
            &[
                OsStr::new("-c"),
                OsStr::new("alias.slow=!echo ready > ready; sleep 10"),
                OsStr::new("slow"),
            ],
            vec![b'x'; OUTPUT_LIMIT],
            &token,
        );
        assert!(
            cancel.join().unwrap(),
            "Git helper must start before cancellation"
        );
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert!(
            repo.read_with_input(
                &[
                    OsStr::new("-c"),
                    OsStr::new("alias.early=!exit 0"),
                    OsStr::new("early")
                ],
                vec![b'x'; OUTPUT_LIMIT],
                &Cancel::default(),
            )
            .is_err(),
            "successful Git exit cannot hide failed input delivery"
        );
        assert!(
            repo.read_with_input(&[], vec![0; OUTPUT_LIMIT + 1], &Cancel::default())
                .is_err()
        );
    }
}
