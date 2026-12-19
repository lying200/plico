//! Single-line review reads. The caller supplies the exact saved editor baseline.
#[cfg(test)]
mod tests;
use crate::{
    git::{Cancel, Repository, Result, is_oid},
    project_files::Project,
    project_log::CommitId,
};
use std::{ffi::OsStr, fs, path::Path};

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
    if token.cancelled() {
        return Err("Cancelled".into());
    }
    let file_error = |error| match error {
        crate::project_files::Error::Io(e) => e.to_string(),
        crate::project_files::Error::Cancelled => "Cancelled".into(),
        _ => "Could not read project file".into(),
    };
    let project = Project::new(root).map_err(file_error)?;
    let current = || project.read_bytes(path, token).map_err(file_error);
    if current()? != baseline {
        return Ok(Attribution::Changed);
    }
    // The editor normalizes lone CRs as newlines, Git only counts LF.
    let text = std::str::from_utf8(baseline).map_err(|_| "Invalid UTF-8")?;
    if text
        .as_bytes()
        .windows(2)
        .any(|w| w[0] == b'\r' && w[1] != b'\n')
        || text.ends_with('\r')
    {
        return Err("Unsupported line endings".into());
    }
    let Some(expected) = text.lines().nth(row) else {
        return Ok(Attribution::NoLine);
    };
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
        return Ok(Attribution::OutsideRepository);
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
        return Ok(Attribution::Untracked);
    }
    let head = repo.review_head(token)?;
    if head.is_none()
        || !index
            .split(|b| *b == b'\t')
            .next()
            .is_some_and(|s| s.ends_with(b" 0"))
    {
        return Ok(Attribution::Uncommitted);
    }

    let line = row + 1;
    let range = format!("{line},{line}");
    let args = [
        "blame",
        "--line-porcelain",
        "--no-textconv",
        "--encoding=UTF-8",
        "-L",
        &range,
        "--",
    ]
    .map(OsStr::new);
    let args = [args.as_slice(), &[name]].concat();
    let bytes = blame(&repo, &args, name, token)?;
    if token.cancelled() {
        return Err("Cancelled".into());
    }
    if current()? != baseline || repo.review_head(token)? != head {
        return Ok(Attribution::Changed);
    }
    parse(&repo, &bytes, line, expected)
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

fn parse(repo: &Repository, bytes: &[u8], line: usize, expected: &str) -> Result<Attribution> {
    const INVALID: &str = "Invalid single-line blame response";
    let mut lines = std::str::from_utf8(bytes).map_err(|_| INVALID)?.lines();
    let mut header = lines.next().ok_or(INVALID)?.split_ascii_whitespace();
    let hash = header.next().filter(|h| is_oid(h)).ok_or(INVALID)?;
    if !header
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|n| n > 0)
        || header.next().and_then(|s| s.parse().ok()) != Some(line)
        || header.next() != Some("1")
        || header.next().is_some()
    {
        return Err(INVALID.into());
    }
    let mut author = None;
    let mut time = None;
    let mut summary = None;
    while let Some(field) = lines.next() {
        if let Some(content) = field.strip_prefix('\t') {
            if lines.next().is_some() {
                return Err(INVALID.into());
            }
            if content != expected {
                return Ok(Attribution::Changed);
            }
            if hash.bytes().all(|b| b == b'0') {
                return Ok(Attribution::Uncommitted);
            }
            return Ok(Attribution::Commit {
                id: CommitId {
                    root: repo.path.clone().into(),
                    hash: hash.into(),
                },
                author: author.ok_or(INVALID)?,
                time: time.ok_or(INVALID)?,
                summary: summary.unwrap_or_default(),
            });
        }
        let label = |text: &str| text.chars().filter(|c| !c.is_control()).take(512).collect();
        if let Some(s) = field.strip_prefix("author ") {
            author = Some(label(s))
        }
        if let Some(s) = field.strip_prefix("author-time ") {
            time = s.parse().ok()
        }
        if let Some(s) = field.strip_prefix("summary ") {
            summary = Some(label(s))
        }
    }
    Err(INVALID.into())
}
