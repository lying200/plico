use super::*;
use crate::project_files::DIRECTORY_LIMIT;
use std::path::Component;

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub dir: bool,
}

const TOO_LARGE: &str = "Scope directory exceeds the entry or name limit";
const INVALID: &str = "Invalid scope directory";

// Loading an expansion never follows child links or reads project file contents.
// Evaluate ignore rules against the same root and in the same order as the scanner.
pub fn children(root: &Path, dir: &Path, cancel: &Cancel) -> Result<Vec<Entry>, String> {
    check(cancel)?;
    let mut chain = vec![PathBuf::new()];
    for c in dir.components() {
        let Component::Normal(name) = c else {
            return Err(INVALID.into());
        };
        if chain.len() >= DEPTH
            || name.eq_ignore_ascii_case(".git")
            || name.eq_ignore_ascii_case("node_modules")
            || name
                .to_str()
                .is_none_or(|s| s.contains([':', '\\', '\0']) || s.ends_with(['.', ' ']))
        {
            return Err(INVALID.into());
        }
        chain.push(chain.last().unwrap().join(name));
    }
    let (info, ignores, entries) = read_layer(root, &chain, cancel)?;
    if ignores.len() != chain.len() || entries.len() > DIRECTORY_LIMIT {
        return Err(TOO_LARGE.into());
    }
    let mut rules = vec![];
    if let Some(text) = info {
        rules.push(compile_rules(root, &text, cancel)?);
    }
    for (dir, text) in chain.iter().zip(ignores) {
        let full = root.join(dir);
        if !dir.as_os_str().is_empty() && ignored(&rules, &full, true) {
            return Err(INVALID.into());
        }
        if let Some(text) = text {
            rules.push(compile_rules(&full, &text, cancel)?)
        }
    }
    let mut items = vec![];
    let mut bytes = 0;
    for (name, folder) in entries {
        check(cancel)?;
        if name.is_empty()
            || name.contains(['/', '\\', ':', '\0'])
            || name.ends_with(['.', ' '])
            || name.eq_ignore_ascii_case(".git")
            || (folder && name.eq_ignore_ascii_case("node_modules"))
        {
            continue;
        }
        let path = dir.join(&name);
        if !ignored(&rules, &root.join(&path), folder) {
            bytes += path.as_os_str().len();
            if bytes > 1024 * 1024 {
                return Err(TOO_LARGE.into());
            }
            items.push(Entry { path, dir: folder });
        }
    }
    items.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| {
                crate::natural_order::compare(
                    &a.path.file_name().unwrap().to_string_lossy(),
                    &b.path.file_name().unwrap().to_string_lossy(),
                )
            })
            .then_with(|| a.path.cmp(&b.path))
    });
    check(cancel)?;
    Ok(items)
}

type Layer = (Option<String>, Vec<Option<String>>, Vec<(String, bool)>);

fn read_layer(root: &Path, chain: &[PathBuf], cancel: &Cancel) -> Result<Layer, String> {
    #[cfg(windows)]
    {
        if let Some((distro, path)) = crate::git::wsl_location(root) {
            let dir = chain.last().unwrap().to_string_lossy().replace('\\', "/");
            let input = serde_json::to_string(&(path, dir, RULE_BYTES, DIRECTORY_LIMIT))
                .map_err(|e| e.to_string())?;
            return wsl::run_request(
                &distro,
                include_str!("tree.py"),
                input,
                cancel,
                |_writer, reader| {
                    let mut data = Vec::new();
                    reader
                        .take(8 * 1024 * 1024)
                        .read_to_end(&mut data)
                        .map_err(|e| e.to_string())?;
                    if data.starts_with(b"null") {
                        return Err(TOO_LARGE.into());
                    }
                    serde_json::from_slice(&data).map_err(|_| WSL_FAILED.into())
                },
            );
        }
        reject_invalid_wsl(root)?;
    }

    let mut bytes = 0;
    let mut ignores = vec![];
    for path in chain {
        check(cancel)?;
        let dir = root.join(path);
        let info = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
        if linked(&info) || !info.is_dir() {
            return Err(INVALID.into());
        }
        let rule = read_rules(&dir.join(".gitignore"))?;
        bytes += rule.as_ref().map_or(0, String::len);
        if bytes > 1024 * 1024 {
            return Err(TOO_LARGE.into());
        }
        ignores.push(rule);
    }
    let info = if [root.join(".git"), root.join(".git/info")]
        .iter()
        .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !linked(&m)))
    {
        read_rules(&root.join(".git/info/exclude"))?
    } else {
        None
    };
    let mut entries = Vec::new();
    for entry in fs::read_dir(root.join(chain.last().unwrap())).map_err(|e| e.to_string())? {
        check(cancel)?;
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(meta) = entry.metadata() else { continue };
        if linked(&meta) || !meta.is_dir() && !meta.is_file() {
            continue;
        }
        if entries.len() >= DIRECTORY_LIMIT {
            return Err(TOO_LARGE.into());
        }
        if let Ok(name) = entry.file_name().into_string() {
            entries.push((name, meta.is_dir()))
        }
    }
    Ok((info, ignores, entries))
}
