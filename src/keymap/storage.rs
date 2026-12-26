//! Only explicit overrides are stored. Validate before publishing or replacing
//! the previous file. A user-supplied keymap never supplies action instances.
use super::*;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 256 * 1024;

fn path() -> io::Result<PathBuf> {
    plico::layout_preferences::keymap_path().ok_or_else(|| {
        io::Error::other(text((
            "User settings directory is unavailable",
            "用户设置目录不可用",
        )))
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        text((
            "Invalid keyboard shortcuts. Using defaults.",
            "快捷键配置无效，已使用默认值。",
        )),
    )
}

pub(super) fn load(catalog: &Catalog) -> io::Result<Overrides> {
    read(&path()?, catalog)
}

pub(super) fn read(path: &Path, catalog: &Catalog) -> io::Result<Overrides> {
    let file = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Overrides::default()),
        other => other?,
    };
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if value["version"] != 1 {
        return Err(invalid());
    }
    let mut changes: Overrides =
        serde_json::from_value(value["overrides"].take()).map_err(|_| invalid())?;
    for entry in &catalog.entries {
        if let Some(keys) = changes.get(&entry.id) {
            if keys.len() > 32
                || keys.iter().enumerate().any(|(i, key)| {
                    !(valid_shortcut(key) || entry.allows_gesture() && key == DOUBLE_SHIFT)
                        || entry.blocks_text_input(key)
                        || keys[..i].contains(key)
                })
            {
                return Err(invalid());
            }
            if keys == &entry.defaults {
                changes.remove(&entry.id);
            }
        }
    }
    Ok(changes)
}

pub(super) fn save(changes: &Overrides) -> io::Result<()> {
    write(&path()?, changes)
}

pub(super) fn write(path: &Path, changes: &Overrides) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({"version":1,"overrides":changes}))?;
    if bytes.len() > LIMIT || changes.values().any(|k| k.len() > 32) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            text(("Too many keyboard shortcuts", "快捷键过多")),
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
    let temp = path.with_file_name(format!(".keymap-{:016x}.tmp", u64::from_ne_bytes(nonce)));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
