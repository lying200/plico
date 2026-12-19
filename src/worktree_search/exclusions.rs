//! Local to one worktree. Neither a Git ignore file nor a history of user queries.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    sync::atomic::{AtomicUsize, Ordering},
};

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
    let path = file(root)?;
    let mut text = String::new();
    match fs::File::open(path) {
        Ok(f) => f
            .take(513)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(text),
        Err(e) => return Err(e.to_string()),
    };
    validate_line(&text)?;
    Ok(text)
}

pub fn save(root: &Path, text: &str) -> Result<(), String> {
    validate_line(text)?;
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
