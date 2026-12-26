//! Local to one worktree. Neither a Git ignore file nor a history of user queries.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    sync::atomic::{AtomicUsize, Ordering},
};
mod pattern;
mod tree;
pub use pattern::{Pattern, edit};
pub use tree::{Entry, children};
#[cfg(test)]
mod tests;

const MAX_STORE: usize = 64 * 1024;
const HEADER: &str = "\0scopes-1\n";
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

// Parentheses and ampersands can be literal characters in a legacy directory
// name. Don't reinterpret them as scope operators when editing migrated rules.
fn legacy_pattern(text: &str) -> String {
    format!(
        "glob:{}",
        text.replace('%', "%25")
            .replace(')', "%29")
            .replace("&&", "%26%26")
            .replace("||", "%7C%7C")
    )
}
fn legacy_globs(text: &str) -> String {
    text.replace("%7C%7C", "||")
        .replace("%26%26", "&&")
        .replace("%29", ")")
        .replace("%25", "%")
}

pub(super) struct Counter {
    pattern: Pattern,
    started: std::time::Instant,
    matched: usize,
    total: usize,
}
impl Counter {
    pub(super) fn limited(&self) -> bool {
        self.total >= 250_000 || self.started.elapsed() >= Duration::from_secs(8)
    }
    pub(super) fn visit(&mut self, relative: &Path) {
        self.total += 1;
        self.matched += usize::from(self.pattern.matches(relative));
    }
    fn finish(self, partial: bool) -> (usize, usize, bool) {
        (self.matched, self.total, partial)
    }
}

/// Count eligible names, independent of the saved scope, mask and expanded nodes.
pub fn count(
    root: &Path,
    pattern: &Pattern,
    cancel: &Cancel,
) -> Result<(usize, usize, bool), String> {
    let _slot = scanner_slot(cancel)?;
    let counter = Counter {
        pattern: pattern.clone(),
        started: std::time::Instant::now(),
        matched: 0,
        total: 0,
    };
    let (exclude, _masks) = patterns(root, "", "")?;
    #[cfg(windows)]
    {
        if let Some((distro, path)) = crate::git::wsl_location(root) {
            let input = serde_json::to_string(&(
                path,
                "",
                (false, false, false, false),
                _masks,
                FILE_LIMIT,
                WIDTH,
                ROWS,
                DEPTH,
                CONTEXT_LINES,
                CONTEXT_WIDTH,
                CONTEXT_BYTES,
                COUNT_LIMIT,
                "count",
                false,
            ))
            .map_err(|e| e.to_string())?;
            return wsl::run_request(
                &distro,
                include_str!("scan.py"),
                input,
                cancel,
                move |_writer, reader| {
                    let mut counter = counter;
                    let mut partial = false;
                    let skipped = wsl::visit_names(std::io::BufReader::new(reader), |path| {
                        if counter.limited() {
                            partial = true
                        } else {
                            counter.visit(path)
                        }
                    })?;
                    Ok(counter.finish(partial || skipped != 0))
                },
            );
        }
        reject_invalid_wsl(root)?;
    }
    let mut scan = Scan {
        options: &Options::default(),
        root,
        cancel,
        target: Target::Count(counter),
        exclude,
        selected: None,
        rules: vec![],
        results: Results::default(),
        visit: |_: &Path| {},
    };
    scan.start()?;
    let Target::Count(counter) = scan.target else {
        unreachable!()
    };
    Ok(counter.finish(scan.results.truncated || scan.results.skipped != 0))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NamedScope {
    pub name: String,
    pub pattern: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scopes {
    pub items: Vec<NamedScope>,
    pub text: Option<String>,
    pub files: Option<String>,
}

impl Scopes {
    pub fn selected(&self, files_only: bool) -> Option<&str> {
        if files_only {
            self.files.as_deref()
        } else {
            self.text.as_deref()
        }
    }
    pub fn select(&mut self, files_only: bool, name: Option<String>) {
        if files_only {
            self.files = name
        } else {
            self.text = name
        }
    }
    pub fn rename(&mut self, index: usize, name: String) {
        let old = &mut self.items[index].name;
        for selected in [&mut self.text, &mut self.files] {
            if selected.as_ref() == Some(old) {
                *selected = Some(name.clone());
            }
        }
        *old = name;
    }
    pub fn remove(&mut self, index: usize) {
        let old = self.items.remove(index).name;
        for selected in [&mut self.text, &mut self.files] {
            if selected.as_ref() == Some(&old) {
                *selected = None;
            }
        }
    }
    fn check_names(&self) -> Result<(), String> {
        let mut names = std::collections::HashSet::from([
            "All Places",
            "Project Files",
            "In Project",
            "所有位置",
            "项目文件",
            "在项目中",
        ]);
        if self.items.len() > 64 {
            return Err("Too many scopes (maximum 64)".into());
        }
        for item in &self.items {
            let name = item.name.trim();
            if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err("Invalid scope name".into());
            }
            if !names.insert(name) {
                return Err("Scope name already exists".into());
            }
        }
        for selected in self.files.iter().chain(&self.text) {
            if !self.items.iter().any(|i| i.name == *selected) {
                return Err("Unknown scope".into());
            }
        }
        Ok(())
    }
    pub fn validate(&self, root: &Path) -> Result<(), String> {
        self.check_names()?;
        for i in &self.items {
            Pattern::parse(root, &i.pattern)?;
        }
        Ok(())
    }
    pub fn load(root: &Path) -> Result<Self, String> {
        let scopes = Self::read(root)?;
        scopes.validate(root)?;
        Ok(scopes)
    }
    fn read(root: &Path) -> Result<Self, String> {
        let mut text = String::new();
        match fs::File::open(file(root)?) {
            Ok(f) => f
                .take(MAX_STORE as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        if text.len() > MAX_STORE {
            return Err("Scope settings exceed 64 KiB".into());
        }
        let Some(body) = text.strip_prefix(HEADER) else {
            // Previous versions wrote one line of glob exclusions. Keep it active
            // in both pickers until the user explicitly chooses another scope.
            validate_line(&text)?;
            if text.is_empty() {
                return Ok(Self::default());
            }
            let name = String::from("Project Exclusions");
            return Ok(Self {
                items: vec![NamedScope {
                    name: name.clone(),
                    pattern: legacy_pattern(&text),
                }],
                text: Some(name.clone()),
                files: Some(name),
            });
        };
        let (items, text, files): (Vec<(String, String)>, _, _) =
            serde_json::from_str(body).map_err(|e| e.to_string())?;
        Ok(Self {
            items: items
                .into_iter()
                .map(|(name, pattern)| NamedScope { name, pattern })
                .collect(),
            text,
            files,
        })
    }
    pub fn save(&self, root: &Path) -> Result<(), String> {
        self.validate(root)?;
        let items: Vec<_> = self.items.iter().map(|i| (&i.name, &i.pattern)).collect();
        let body =
            serde_json::to_string(&(items, &self.text, &self.files)).map_err(|e| e.to_string())?;
        let contents = format!("{HEADER}{body}");
        if contents.len() > MAX_STORE {
            return Err("Scope settings exceed 64 KiB".into());
        }
        let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::load(root)?; // Don't overwrite an unreadable or newer format.
        replace(&file(root)?, &contents).map_err(|e| e.to_string())
    }
    pub(super) fn active(root: &Path, files_only: bool) -> Result<Option<Pattern>, String> {
        let scopes = Self::read(root)?;
        scopes.check_names()?;
        scopes
            .items
            .iter()
            .find(|s| Some(s.name.as_str()) == scopes.selected(files_only))
            .map(|i| Pattern::parse(root, &i.pattern))
            .transpose()
    }
}

fn identity(root: &Path) -> Vec<u8> {
    #[cfg(windows)]
    {
        // Share wsl$ and wsl.localhost settings without folding Linux path case.
        if let Some((distro, path)) = crate::git::wsl_location(root) {
            return format!("wsl:{distro}{path}").into_bytes();
        }
        if let Some(name) = root.to_str() {
            let name = name.replace('/', "\\").to_lowercase();
            let name = name.trim_end_matches('\\');
            if let Some(share) = name.strip_prefix(r"\\?\unc\") {
                return format!(r"\\{share}").into_bytes();
            }
            return name.trim_start_matches(r"\\?\").as_bytes().to_vec();
        }
    }
    root.as_os_str().as_encoded_bytes().to_owned()
}

fn file(root: &Path) -> Result<PathBuf, String> {
    let hash = Sha256::digest(identity(root));
    crate::layout_preferences::settings_path()
        .map(|p| p.with_file_name(format!("search-exclusions-{hash:x}")))
        .ok_or_else(|| "User settings directory is unavailable".into())
}

pub fn load(root: &Path) -> Result<String, String> {
    let scopes = Scopes::load(root)?;
    Ok(legacy_globs(
        scopes
            .items
            .first()
            .and_then(|i| i.pattern.strip_prefix("glob:"))
            .unwrap_or(""),
    ))
}

pub fn save(root: &Path, text: &str) -> Result<(), String> {
    validate_line(text)?;
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = Scopes::load(root)?;
    if !previous.items.is_empty()
        && (previous.items.len() != 1
            || previous.items[0].name != "Project Exclusions"
            || !previous.items[0].pattern.starts_with("glob:"))
    {
        return Err("Use the named scope editor".into());
    }
    let path = file(root)?;
    if text.split(',').all(|s| s.trim().is_empty()) {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    // Reject invalid globs before replacing a good setting.
    patterns(root, text, "")?;
    replace(&path, text).map_err(|e| e.to_string())
}

fn replace(path: &Path, text: &str) -> io::Result<()> {
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    fs::create_dir_all(path.parent().unwrap())?;
    let id = SERIAL.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
    let mut f = fs::File::create_new(&tmp)?;
    let written = f.write_all(text.as_bytes());
    drop(f);
    let result = written.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(all(test, windows))]
#[test]
fn project_identity_preserves_linux_case_and_unifies_unc_aliases() {
    let key = |s: &str| identity(Path::new(s));
    assert_eq!(key(r"C:\中文 目录"), key(r"\\?\c:\中文 目录\"));
    let root = key(r"\\wsl$\legion-wsl\home\Demo");
    assert_eq!(root, key(r"\\?\UNC\wsl.localhost\Legion-WSL\home\Demo\"));
    assert_ne!(root, key(r"\\wsl$\legion-wsl\home\demo"));
    assert_ne!(root, key(r"\\wsl$\other\home\Demo"));
}
