//! One bounded pass over the working tree. No file list or editor cache.
use crate::{
    git::Cancel,
    project_files::{FILE_LIMIT, linked},
};
use ignore::{
    gitignore::{Gitignore, GitignoreBuilder},
    overrides::{Override, OverrideBuilder},
};
use regex::{Regex, RegexBuilder};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub mod definitions;
pub mod exclusions;
mod humps;
mod names;
mod options;
pub use names::{FileMatch, NAME_LIMIT};
pub use options::{INVALID_DIRECTORY, INVALID_MASK, INVALID_REGEX, Options};
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod wsl;

const ROWS: usize = 500;
const WIDTH: usize = 240;
const CONTEXT_LINES: usize = 19;
const CONTEXT_WIDTH: usize = 96;
// Up to 500 × 18 × 192 UTF-8 bytes outside the matching snippets.
const CONTEXT_BYTES: usize = 192;
pub const COUNT_LIMIT: usize = 10_000;
const DEPTH: usize = 64;
const RULE_BYTES: usize = 256 * 1024;
pub const INVALID_INPUT: &str = "Search text and exclusions must each fit on one line (512 bytes)";
pub const WSL_FAILED: &str =
    "WSL search failed (requires Python 3 and ripgrep in the distribution)";
pub const WSL_TIMEOUT: &str = "WSL search timed out";
pub const WSL_PATH: &str = "Unsupported WSL path";
// Canceled jobs can outlive a dropped GPUI task. Never overlap their file buffers.
static SCANNER: Mutex<()> = Mutex::new(());

#[derive(Debug)]
pub struct Hit {
    pub path: PathBuf,
    /// Zero based, like FileTab::jump_to_line.
    pub line: usize,
    pub text: String,
    pub matched: std::ops::Range<usize>,
    pub occurrences: usize,
    /// Snapshot from the same scan, with an empty slot for the highlighted snippet.
    pub context: Vec<String>,
    pub context_start: usize,
}
#[derive(Default, Debug)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub files: Vec<FileMatch>,
    /// Declaration lookups need only source paths, not matching lines or previews.
    definition_paths: Vec<PathBuf>,
    pub line: Option<usize>,
    pub truncated: bool,
    pub skipped: usize,
}

fn check(cancel: &Cancel) -> Result<(), String> {
    if cancel.cancelled() {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

pub fn search(root: &Path, query: &str, exclude: &str, cancel: &Cancel) -> Result<Results, String> {
    run(root, query, exclude, cancel, |_| {})
}

pub fn find_files(
    root: &Path,
    query: &str,
    active: Option<&Path>,
    cancel: &Cancel,
) -> Result<Results, String> {
    scan(root, query, Scope::Files(active), cancel, |_| {})
}

fn run(
    root: &Path,
    query: &str,
    exclude: &str,
    cancel: &Cancel,
    visit: impl Fn(&Path),
) -> Result<Results, String> {
    scan(root, query, Scope::Text(exclude), cancel, visit)
}

enum Scope<'a> {
    Text(&'a str),
    Snapshot(&'a str, Option<&'a str>),
    Files(Option<&'a Path>),
}

enum Target {
    Text(Regex),
    Files(names::Matcher),
    Count(exclusions::Counter),
}

fn validate_line(text: &str) -> Result<(), String> {
    if text.len() > 512 || text.contains(['\r', '\n', '\0']) {
        return Err(INVALID_INPUT.into());
    }
    Ok(())
}

fn patterns(
    root: &Path,
    project: &str,
    temporary: &str,
) -> Result<(Override, Vec<String>), String> {
    let mut builder = OverrideBuilder::new(root);
    let mut masks = vec!["!.git".to_owned(), "!node_modules/".to_owned()];
    for part in project
        .split(',')
        .chain(temporary.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pattern = part.replace('\\', "/");
        // An excluded subtree must be pruned at its root, even for "dist/**".
        let mask = if let Some(dir) = pattern.strip_suffix("/**") {
            format!("!{dir}/")
        } else {
            format!("!{pattern}")
        };
        builder.add(&mask).map_err(|e| e.to_string())?;
        masks.push(mask);
    }
    Ok((builder.build().map_err(|e| e.to_string())?, masks))
}

fn scan(
    root: &Path,
    query: &str,
    scope: Scope<'_>,
    cancel: &Cancel,
    visit: impl Fn(&Path),
) -> Result<Results, String> {
    scan_with(root, query, &Options::default(), scope, cancel, visit)
}

pub fn search_with(
    root: &Path,
    query: &str,
    exclude: &str,
    options: &Options,
    cancel: &Cancel,
) -> Result<Results, String> {
    scan_with(root, query, options, Scope::Text(exclude), cancel, |_| {})
}

/// A Find tab keeps its original scope even if another tab changes the project default.
pub fn search_snapshot(
    root: &Path,
    query: &str,
    exclude: &str,
    options: &Options,
    pattern: Option<&str>,
    cancel: &Cancel,
) -> Result<Results, String> {
    scan_with(
        root,
        query,
        options,
        Scope::Snapshot(exclude, pattern),
        cancel,
        |_| {},
    )
}

fn scan_with(
    root: &Path,
    query: &str,
    options: &Options,
    scope: Scope<'_>,
    cancel: &Cancel,
    visit: impl Fn(&Path),
) -> Result<Results, String> {
    let exclude = match scope {
        Scope::Text(s) | Scope::Snapshot(s, _) => s,
        Scope::Files(_) => "",
    };
    check(cancel)?;
    if query.is_empty() {
        return Ok(Results::default());
    }
    validate_line(query)?;
    validate_line(exclude)?;
    let _slot = scanner_slot(cancel)?;
    check(cancel)?;
    let target = match scope {
        Scope::Text(_) | Scope::Snapshot(_, _) => Target::Text(options.expression(query)?),
        Scope::Files(active) => {
            let Some(mut names) = names::Matcher::new(query) else {
                return Ok(Results::default());
            };
            names.active = active.map(Path::to_owned);
            names.project = root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            Target::Files(names)
        }
    };
    let selected = match scope {
        Scope::Snapshot(_, pattern) => pattern
            .map(|s| exclusions::Pattern::parse(root, s))
            .transpose()?,
        _ => exclusions::Scopes::active(root, matches!(scope, Scope::Files(_)))?,
    };
    if selected
        .as_ref()
        .is_some_and(|p| !p.may_include_dir(Path::new("")))
    {
        return Ok(Results::default());
    }
    let (exclude, _masks) = patterns(root, "", exclude)?;
    #[cfg(windows)]
    {
        if let Some((distro, path)) = crate::git::wsl_location(root) {
            let mut masks = _masks;
            if let Some(pattern) = &selected {
                pattern.prune_masks(&mut masks);
            }
            return wsl::search(
                &distro, &path, query, options, &masks, cancel, target, selected,
            );
        }
        reject_invalid_wsl(root)?;
    }
    let mut scan = Scan {
        options,
        root,
        cancel,
        target,
        exclude,
        selected,
        rules: vec![],
        results: Results::default(),
        visit,
    };
    scan.start()?;
    if let Target::Files(names) = scan.target {
        return Ok(names.finish(scan.results.skipped));
    }
    Ok(scan.results)
}

fn scanner_slot(cancel: &Cancel) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    loop {
        check(cancel)?;
        match SCANNER.try_lock() {
            Ok(lock) => return Ok(lock),
            Err(std::sync::TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(windows)]
fn reject_invalid_wsl(root: &Path) -> Result<(), String> {
    let unc = root
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let server = unc
        .strip_prefix(r"\\?\unc\")
        .or_else(|| unc.strip_prefix(r"\\"))
        .and_then(|tail| tail.split('\\').next());
    if matches!(server, Some("wsl.localhost" | "wsl$")) {
        return Err(WSL_PATH.into());
    }
    Ok(())
}

impl<F: Fn(&Path)> Scan<'_, F> {
    fn start(&mut self) -> Result<(), String> {
        let root = self.root;
        let meta = fs::symlink_metadata(root).map_err(|e| e.to_string())?;
        if linked(&meta) || !meta.is_dir() {
            return Err("Invalid search root".into());
        }
        // A linked worktree can have a .git pointer file. Never follow it or a linked info directory.
        if [root.join(".git"), root.join(".git/info")]
            .iter()
            .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !linked(&m)))
        {
            self.add_rules(root, &root.join(".git/info/exclude"))?;
        }
        self.walk(root, 0)?;
        check(self.cancel)
    }
}

struct Scan<'a, F> {
    options: &'a Options,
    root: &'a Path,
    cancel: &'a Cancel,
    target: Target,
    exclude: Override,
    selected: Option<exclusions::Pattern>,
    rules: Vec<Gitignore>,
    results: Results,
    visit: F,
}
fn read_rules(file: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if linked(&meta) || !meta.is_file() => return Ok(None),
        Err(e) => return Err(e.to_string()),
        _ => {}
    }
    let mut text = String::new();
    fs::File::open(file)
        .and_then(|f| f.take(RULE_BYTES as u64 + 1).read_to_string(&mut text))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if text.len() > RULE_BYTES {
        return Err(format!("Ignore file too large: {}", file.display()));
    }
    Ok(Some(text))
}
fn compile_rules(dir: &Path, text: &str, cancel: &Cancel) -> Result<Gitignore, String> {
    let mut rules = GitignoreBuilder::new(dir);
    for line in text.trim_start_matches('\u{feff}').lines() {
        check(cancel)?;
        rules
            .add_line(None, line)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    rules.build().map_err(|e| e.to_string())
}
fn ignored(rules: &[Gitignore], path: &Path, folder: bool) -> bool {
    rules
        .iter()
        .rev()
        .map(|r| r.matched(path, folder))
        .find(|m| !m.is_none())
        .is_some_and(|m| m.is_ignore())
}
impl<F: Fn(&Path)> Scan<'_, F> {
    fn add_rules(&mut self, dir: &Path, file: &Path) -> Result<(), String> {
        if let Some(text) = read_rules(file)? {
            self.rules.push(compile_rules(dir, &text, self.cancel)?);
        }
        Ok(())
    }
    fn walk(&mut self, dir: &Path, depth: usize) -> Result<(), String> {
        check(self.cancel)?;
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if depth == 0 => return Err(e.to_string()),
            Err(_) => {
                self.results.skipped += 1;
                return Ok(());
            }
        };
        (self.visit)(dir);
        let inherited = self.rules.len();
        self.add_rules(dir, &dir.join(".gitignore"))?;
        for entry in entries {
            check(self.cancel)?;
            if let Target::Count(count) = &self.target
                && count.limited()
            {
                self.results.truncated = true;
                break;
            }
            let Ok(entry) = entry else {
                self.results.skipped += 1;
                continue;
            };
            let name = entry.file_name();
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let path = entry.path();
            // DirEntry::metadata does not follow links. Windows already has it
            // from enumeration, so this avoids reopening every candidate.
            let Ok(meta) = entry.metadata() else {
                self.results.skipped += 1;
                continue;
            };
            let folder = meta.is_dir();
            let relative = path.strip_prefix(self.root).unwrap();
            if (folder && !self.options.descend(relative))
                || (!folder && !self.options.accepts(relative))
            {
                continue;
            }
            if linked(&meta)
                || (folder && name.eq_ignore_ascii_case("node_modules"))
                || self.exclude.matched(&path, folder).is_ignore()
                || ignored(&self.rules, &path, folder)
                || self.selected.as_ref().is_some_and(|scope| {
                    if folder {
                        !scope.may_include_dir(relative)
                    } else {
                        !scope.matches(relative)
                    }
                })
            {
                continue;
            }
            if folder {
                if depth + 1 >= DEPTH {
                    self.results.skipped += 1;
                    continue;
                }
                self.walk(&path, depth + 1)?;
            } else if meta.is_file() {
                if meta.len() > FILE_LIMIT as u64 {
                    self.results.skipped += usize::from(self.options.definitions);
                    continue;
                }
                (self.visit)(&path);
                if self.file(&path).is_err() {
                    self.results.skipped += 1
                }
            }
            if self.results.truncated {
                break;
            }
        }
        self.rules.truncate(inherited);
        Ok(())
    }
    fn file(&mut self, path: &Path) -> io::Result<()> {
        let relative = path.strip_prefix(self.root).unwrap();
        let pattern = match &mut self.target {
            Target::Count(count) => {
                count.visit(relative);
                return Ok(());
            }
            Target::Files(names) => {
                names.consider(relative);
                return Ok(());
            }
            Target::Text(pattern) => pattern,
        };
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(FILE_LIMIT as u64 + 1)
            .read_to_end(&mut data)?;
        let text = if data.len() > FILE_LIMIT || data.contains(&0) {
            None
        } else {
            std::str::from_utf8(&data).ok()
        };
        let Some(text) = text else {
            self.results.skipped += usize::from(self.options.definitions);
            return Ok(());
        };
        let text = text.trim_start_matches('\u{feff}');
        if self.options.definitions {
            if definitions::contains_symbol(pattern, text, self.cancel) {
                if self.results.definition_paths.len() == ROWS {
                    self.results.truncated = true;
                } else {
                    self.results.definition_paths.push(relative.to_owned());
                }
            }
            return Ok(());
        }
        let mut offset = 0;
        for (line, raw) in text.split_inclusive('\n').enumerate() {
            let begin = offset;
            offset += raw.len();
            let s = raw.trim_end_matches(['\n', '\r']);
            if self.cancel.cancelled() {
                break;
            }
            let mut matches = pattern.find_iter(s);
            let Some(found) = matches.next() else {
                continue;
            };
            if self.results.hits.len() == ROWS {
                self.results.truncated = true;
                break;
            }
            let start = s[..found.start()]
                .char_indices()
                .rev()
                .nth(39)
                .map_or(0, |(i, _)| i);
            let snippet = &s[start..];
            let end = snippet
                .char_indices()
                .nth(WIDTH)
                .map_or(snippet.len(), |(i, _)| i);
            let (context_start, context) = context(text, line, begin, offset, raw.ends_with('\n'));
            self.results.hits.push(Hit {
                path: relative.to_owned(),
                line,
                text: snippet[..end].to_owned(),
                matched: found.start() - start..(found.end() - start).min(end),
                occurrences: 1 + matches.take(COUNT_LIMIT).count(),
                context_start,
                context,
            });
        }
        Ok(())
    }
}

fn context(
    text: &str,
    line: usize,
    begin: usize,
    offset: usize,
    terminated: bool,
) -> (usize, Vec<String>) {
    let clip = |s: &str| {
        s[..s.floor_char_boundary(CONTEXT_BYTES)]
            .trim_end_matches('\r')
            .chars()
            .take(CONTEXT_WIDTH)
            .collect::<String>()
    };
    let mut rows = text[..begin]
        .rsplit_terminator('\n')
        .take(CONTEXT_LINES / 2)
        .map(clip)
        .collect::<Vec<_>>();
    rows.reverse();
    let first = line - rows.len();
    rows.push(String::new());
    if terminated {
        rows.extend(
            text[offset..]
                .split('\n')
                .take(CONTEXT_LINES - rows.len())
                .map(clip),
        );
    }
    (first, rows)
}
