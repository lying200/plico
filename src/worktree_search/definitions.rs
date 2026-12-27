//! Candidate paths for declaration lookup. Never fall back from a revision to the working tree.
use super::*;
use crate::git::{Repository, is_oid};
use std::ffi::OsStr;

/// A skipped source can hide a second declaration even if only one file matched.
pub fn working_candidates(
    root: &Path,
    word: &str,
    options: &Options,
    cancel: &Cancel,
) -> Result<(Vec<PathBuf>, bool, usize), String> {
    let mut options = options.clone();
    options.definitions = true;
    // Search a literal identifier. A regex word boundary loses leading '$'.
    options.words = false;
    options.regex = false;
    let results = search_with(root, word, "", &options, cancel)?;
    Ok((results.definition_paths, results.truncated, results.skipped))
}

pub(super) fn contains_symbol(pattern: &Regex, text: &str, cancel: &Cancel) -> bool {
    // Mirror scan.py. Include Unicode combining marks and JS identifier dollars.
    let part = |c: char| c == '$' || c.is_alphanumeric() || regex_syntax::is_word_character(c);
    for found in pattern.find_iter(text) {
        if cancel.cancelled() {
            return false;
        }
        if !text[..found.start()].chars().next_back().is_some_and(part)
            && !text[found.end()..].chars().next().is_some_and(part)
        {
            return true;
        }
    }
    false
}

/// Check the selected project scope for one known declaration path. Never
/// enumerate dependencies or make them searchable through the normal scanner.
pub fn allows_explicit_type(root: &Path, path: &Path) -> Result<bool, String> {
    Ok(exclusions::Scopes::active(root, false)?.is_none_or(|scope| scope.matches(path)))
}

/// An editor can contain the first occurrence of a symbol in a file. Check
/// open drafts against the same ancestor rules even if disk search missed it.
pub fn allows_draft(root: &Path, path: &Path, token: &Cancel) -> Result<bool, String> {
    let mut rules = vec![];
    let scope = exclusions::Scopes::active(root, false)?;
    if scope.is_some_and(|p| !p.matches(path)) {
        return Ok(false);
    }
    let mut dir = root.to_owned();
    let mut parts = path.components().peekable();
    if [root, &root.join(".git"), &root.join(".git/info")]
        .iter()
        .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !linked(&m)))
        && let Some(text) = read_rules(&root.join(".git/info/exclude"))?
    {
        rules.push(compile_rules(root, &text, token)?);
    }
    while let Some(std::path::Component::Normal(name)) = parts.next() {
        check(token)?;
        let folder = parts.peek().is_some();
        if name.eq_ignore_ascii_case(".git")
            || (folder && name.eq_ignore_ascii_case("node_modules"))
            || rules.len() > DEPTH
        {
            return Ok(false);
        }
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !linked(&m)) {
            return Ok(false);
        }
        if let Some(text) = read_rules(&dir.join(".gitignore"))? {
            rules.push(compile_rules(&dir, &text, token)?)
        }
        dir.push(name);
        if ignored(&rules, &dir, folder) {
            return Ok(false);
        }
        if !folder {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn revision_candidates(
    root: &Path,
    revision: &str,
    symbol: &str,
    cancel: &Cancel,
) -> Result<Vec<PathBuf>, String> {
    check(cancel)?;
    validate_line(symbol)?;
    if symbol.is_empty() || !is_oid(revision) {
        return Err("Invalid definition lookup".into());
    }
    let scope = exclusions::Scopes::active(root, false)?;
    let repo = Repository::new(root.to_owned());
    let bytes = repo.read(
        &[
            OsStr::new("grep"),
            // Let the snapshot reader report binary or undecodable matches as
            // incomplete rather than silently hiding them from the resolver.
            "-a".as_ref(),
            "-l".as_ref(),
            "-z".as_ref(),
            "-F".as_ref(),
            "--no-textconv".as_ref(),
            "-e".as_ref(),
            symbol.as_ref(),
            revision.as_ref(),
            "--".as_ref(),
            ".".as_ref(),
            ":(exclude,glob)**/node_modules/**".as_ref(),
        ],
        cancel,
    )?;
    let mut paths = vec![];
    for item in bytes.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        check(cancel)?;
        let Some(relative) = item
            .strip_prefix(revision.as_bytes())
            .and_then(|s| s.strip_prefix(b":"))
        else {
            return Err("Invalid revision search result".into());
        };
        let path = Path::new(std::str::from_utf8(relative).map_err(|_| "Invalid revision path")?);
        if !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
            || scope.as_ref().is_some_and(|s| !s.matches(path))
        {
            continue;
        }
        paths.push(path.to_owned());
        if paths.len() > COUNT_LIMIT {
            return Err("Too many matching files".into());
        }
    }
    Ok(paths)
}
