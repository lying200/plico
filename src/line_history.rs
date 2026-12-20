//! One bounded snapshot per visible annotation gutter, independent of the editor draft.
#[cfg(test)]
mod tests;
pub fn diff_target(
    id: &CommitId,
    path: &Path,
    token: &Cancel,
) -> Result<crate::diff_target::Target> {
    let repo = Repository::new(id.root.as_ref());
    let ids = std::slice::from_ref(&id.hash);
    let commit = repo
        .snapshot_commits(ids, ids, token)?
        .commits
        .into_iter()
        .find(|c| c.id == id.hash)
        .ok_or("Revision unavailable")?;
    let change = repo
        .review_details(&commit, token)?
        .files
        .into_iter()
        .find(|c| c.path == path)
        .ok_or("File unavailable at the annotated revision")?;
    crate::diff_target::Target::new(repo, Some(commit), change)
}
use crate::{
    git::{Cancel, Repository, Result, is_oid},
    project_files::Project,
    project_log::CommitId,
};
use std::{collections::HashMap, ffi::OsStr, fs, path::Path, sync::Arc, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub enum Attribution {
    Commit {
        id: CommitId,
        author: String,
        time: i64,
        summary: String,
    },
    Uncommitted,
    Untracked,
    OutsideRepository,
    Changed,
    NoLine,
}

pub fn lookup(
    root: &Path,
    path: &Path,
    baseline: &[u8],
    row: usize,
    token: &Cancel,
) -> Result<Attribution> {
    let saved = Project::new(root)
        .and_then(|p| p.read_bytes(path, token))
        .map_err(|e| format!("{e:?}"))?;
    if saved != baseline {
        return Ok(Attribution::Changed);
    }
    let draft = crate::file_document::Document::new(saved).map_err(|_| "Unsupported source")?;
    if row >= draft.text().lines().count() {
        return Ok(Attribution::NoLine);
    }
    let map = match load(root, path, token) {
        Ok(map) => map,
        Err(e) if e == "Untracked" => return Ok(Attribution::Untracked),
        Err(e) if e == "Uncommitted changes" => return Ok(Attribution::Uncommitted),
        Err(e) if e == "File is outside Git" => return Ok(Attribution::OutsideRepository),
        Err(e) => return Err(e),
    };
    Ok(
        match map
            .map(draft.text(), token)?
            .get(row)
            .and_then(Option::as_ref)
        {
            Some(c) => Attribution::Commit {
                id: c.id.clone(),
                author: c.author.clone(),
                time: c.time,
                summary: c.summary.clone(),
            },
            None => Attribution::Uncommitted,
        },
    )
}
#[derive(Debug)]
pub struct Revision {
    pub id: CommitId,
    pub author: String,
    pub email: String,
    pub time: i64,
    pub summary: String,
    pub latest: bool,
    pub shade: usize,
}

#[derive(Debug)]
pub struct Snapshot {
    pub head: String,
    pub path: std::path::PathBuf,
    original: String,
    rows: Vec<Arc<Revision>>,
}
pub type Rows = Vec<Option<Arc<Revision>>>;
impl Snapshot {
    pub fn map(&self, text: &str, token: &Cancel) -> Result<Rows> {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if text.len() > crate::project_files::FILE_LIMIT || text.lines().take(50001).count() > 50000
        {
            return Err("Annotation limit exceeded".into());
        }
        let before: Vec<_> = self.original.lines().collect();
        let after: Vec<_> = text.lines().collect();
        let mut rows = vec![None; after.len()];
        let diff = similar::TextDiff::configure()
            .timeout(Duration::from_millis(200))
            .diff_slices(&before, &after);
        for op in diff.ops() {
            if token.cancelled() {
                return Err("Cancelled".into());
            }
            if op.tag() == similar::DiffTag::Equal {
                for (a, b) in op.old_range().zip(op.new_range()) {
                    if before[a] == after[b] {
                        rows[b] = Some(self.rows[a].clone())
                    }
                }
            }
        }
        Ok(rows)
    }
}

pub fn load(root: &Path, path: &Path, token: &Cancel) -> Result<Arc<Snapshot>> {
    revalidate(root, path, token, None)
}

/// Reuse a fixed revision for file notifications and fallback polls after checking
/// that the tracked path still belongs to the same worktree and HEAD.
pub fn revalidate(
    root: &Path,
    path: &Path,
    token: &Cancel,
    previous: Option<Arc<Snapshot>>,
) -> Result<Arc<Snapshot>> {
    if token.cancelled() {
        return Err("Cancelled".into());
    }
    let project = Project::new(root).map_err(|_| "Could not read project file")?;
    let full = project
        .resolve(path, token)
        .map_err(|_| "Could not read project file")?;
    if !full.is_file() {
        return Err("Could not read project file".into());
    }
    let mut dir = path.parent();
    while let Some(relative) = dir {
        let candidate = project.root().join(relative);
        match fs::symlink_metadata(candidate.join(".git")) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => dir = relative.parent(),
            Err(e) => return Err(e.to_string()),
        }
    }
    let Some(relative) = dir else {
        return Err("File is outside Git".into());
    };
    project.repository_at(relative, token)?;
    let repo = Repository::new(if relative.as_os_str().is_empty() {
        root.to_owned()
    } else {
        root.join(relative)
    });
    let name = path
        .strip_prefix(relative)
        .map_err(|e| e.to_string())?
        .as_os_str();
    // check-attr uses Git's slash-separated spelling to match nested rules.
    #[cfg(windows)]
    let normalized = name.to_str().ok_or("Invalid filename")?.replace('\\', "/");
    #[cfg(windows)]
    let name = OsStr::new(&normalized);
    let index = repo.review_read(
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
            OsStr::new("--"),
            name,
        ],
        token,
    )?;
    if index.is_empty() {
        return Err("Untracked".into());
    }
    let head = repo.review_head(token)?;
    let head = head.ok_or("Uncommitted changes")?;
    if !index.split(|b| *b == b'\t').next().is_some_and(|s| {
        s.ends_with(b" 0") && (s.starts_with(b"100644 ") || s.starts_with(b"100755 "))
    }) {
        return Err("Uncommitted changes".into());
    }

    if let Some(snapshot) = previous
        && snapshot.head == head
        && snapshot.path == Path::new(name)
        && snapshot
            .rows
            .first()
            .is_some_and(|r| *r.id.root == repo.path)
    {
        return Ok(snapshot);
    }
    // A newly staged file has an index entry but no committed lines yet.
    let tree = repo.review_read(
        &[
            OsStr::new("--literal-pathspecs"),
            OsStr::new("ls-tree"),
            OsStr::new("-z"),
            OsStr::new(&head),
            OsStr::new("--"),
            name,
        ],
        token,
    )?;
    if !tree.starts_with(b"100644 blob ") && !tree.starts_with(b"100755 blob ") {
        return Err("Uncommitted changes".into());
    }
    let args = [
        "blame",
        "--porcelain",
        "--no-textconv",
        "--encoding=UTF-8",
        "-L",
        "1,50001",
        &head,
        "--",
    ]
    .map(OsStr::new);
    let args = [args.as_slice(), &[name]].concat();
    let bytes = blame(&repo, &args, name, token)?;
    if token.cancelled() {
        return Err("Cancelled".into());
    }
    if repo.review_head(token)?.as_ref() != Some(&head) {
        return Err("File or HEAD changed. Reload and try again.".into());
    }
    parse(&repo, &bytes, &head, Path::new(name), token).map(Arc::new)
}

fn blame(repo: &Repository, args: &[&OsStr], name: &OsStr, token: &Cancel) -> Result<Vec<u8>> {
    #[cfg(windows)]
    if crate::git::wsl_location(&repo.path).is_some() {
        // The bridge checks Linux clean/process filters. Do not silently
        // switch execution environments after that check or on disconnect.
        return crate::git::wsl::query(&repo.path, args, token)
            .ok_or("WSL Git Blame unavailable")??
            .data();
    }
    // Worktree blame may run a clean filter even with --no-textconv.
    let attrs = repo.read(
        &[
            OsStr::new("check-attr"),
            OsStr::new("-z"),
            OsStr::new("--all"),
            OsStr::new("--"),
            name,
        ],
        token,
    )?;
    // --all distinguishes missing attributes from a literal driver named
    // "unspecified". Each NUL-delimited triple is path, key, value.
    if attrs
        .split(|b| *b == 0)
        .skip(1)
        .step_by(3)
        .any(|key| key == b"filter")
    {
        return Err("Git Blame unavailable for filtered files".into());
    }
    repo.read(args, token)
}

fn parse(
    repo: &Repository,
    bytes: &[u8],
    head: &str,
    path: &Path,
    token: &Cancel,
) -> Result<Snapshot> {
    const BAD: &str = "Invalid Git Blame response";
    let root = Arc::new(repo.path.clone());
    let mut commits = HashMap::<&str, Revision>::new();
    let mut hashes = Vec::new();
    let mut original = String::new();
    let mut lines = std::str::from_utf8(bytes).map_err(|_| BAD)?.lines();
    while let Some(header) = lines.next() {
        if token.cancelled() {
            return Err("Cancelled".into());
        }
        if hashes.len() >= 50000 {
            return Err("Annotation limit exceeded".into());
        }
        let mut fields = header.split_ascii_whitespace();
        let hash = fields
            .next()
            .filter(|h| is_oid(h) && h.len() == head.len() && h.bytes().any(|b| b != b'0'))
            .ok_or(BAD)?;
        if fields
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_default()
            == 0
            || fields.next().and_then(|v| v.parse::<usize>().ok()) != Some(hashes.len() + 1)
            || fields
                .next()
                .is_some_and(|s| s.parse::<usize>().unwrap_or(0) == 0)
            || fields.next().is_some()
        {
            return Err(BAD.into());
        }
        let (mut author, mut email, mut time, mut summary) = (None, None, None, None);
        let text = loop {
            let field = lines.next().ok_or(BAD)?;
            if let Some(text) = field.strip_prefix('\t') {
                break text;
            }
            if let Some(s) = field.strip_prefix("author ") {
                author = Some(s)
            }
            if let Some(s) = field.strip_prefix("author-mail ") {
                email = Some(s)
            }
            if let Some(s) = field.strip_prefix("author-time ") {
                time = s.parse().ok()
            }
            if let Some(s) = field.strip_prefix("summary ") {
                summary = Some(s)
            }
        };
        if let std::collections::hash_map::Entry::Vacant(entry) = commits.entry(hash) {
            let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(512).collect();
            entry.insert(Revision {
                id: CommitId {
                    root: root.clone(),
                    hash: hash.into(),
                },
                author: clean(author.ok_or(BAD)?),
                email: clean(email.ok_or(BAD)?),
                time: time.ok_or(BAD)?,
                summary: clean(summary.unwrap_or_default()),
                latest: hash == head,
                shade: 0,
            });
        }
        if text.contains(['\r', '\0']) {
            return Err("Unsupported source".into());
        }
        original.push_str(if hashes.is_empty() {
            text.trim_start_matches('\u{feff}')
        } else {
            text
        });
        original.push('\n');
        hashes.push(hash);
    }
    let mut dates: Vec<_> = commits.values().map(|c| c.time).collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    let commits: HashMap<_, _> = commits
        .into_iter()
        .map(|(hash, mut c)| {
            c.shade = dates.partition_point(|d| *d > c.time) * 5 / dates.len();
            (hash, Arc::new(c))
        })
        .collect();
    Ok(Snapshot {
        head: head.into(),
        path: path.to_owned(),
        original,
        rows: hashes.into_iter().map(|h| commits[h].clone()).collect(),
    })
}
