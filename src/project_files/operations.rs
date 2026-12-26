//! Explicit Project operations. Rebased 2450423: CopyPasteDelegator,
//! CopyFilesOrDirectoriesHandler, MoveFilesOrDirectoriesUtil and DeleteHandler.
//! Operation paths are relative to a fixed project. No Git staging or checkout.
use super::{Entry, Kind, Project, linked, project_path_text};
use crate::{git::Cancel, i18n::t};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[cfg(windows)]
mod recycle;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod wsl;

pub const RECYCLE_SUPPORTED: bool = cfg!(windows);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewFile,
    NewDirectory,
    Rename,
    Copy,
    Move,
    Delete,
}

impl Action {
    pub fn creating(self) -> bool {
        matches!(self, Self::NewFile | Self::NewDirectory)
    }
    pub fn transferring(self) -> bool {
        matches!(self, Self::Copy | Self::Move)
    }
}

/// A changed selection must not redirect an open confirmation to a replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    kind: Kind,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(windows)]
    wsl_id: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Prepared {
    project: Project,
    source: Entry,
    stamp: Stamp,
    action: Action,
}

#[derive(Debug)]
pub struct Change {
    pub removed: Option<Entry>,
    pub added: Option<Entry>,
}

fn check(cancel: &Cancel) -> Result<(), String> {
    if cancel.cancelled() {
        return Err(t("Cancelled").into());
    }
    Ok(())
}

fn path_error(e: super::Error) -> String {
    match e {
        super::Error::Cancelled => t("Cancelled").into(),
        super::Error::Io(error) => error.to_string(),
        _ => t("Choose a location in the project without links or Git metadata.").into(),
    }
}

fn valid_component(name: &OsStr) -> bool {
    if super::git_admin(name) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if name.eq_ignore_ascii_case(".git") {
        return false;
    }
    #[cfg(windows)]
    {
        let value = name.to_string_lossy();
        let stem = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if value.ends_with(['.', ' '])
            || value.contains([':', '*', '?', '"', '<', '>', '|'])
            || value.chars().any(char::is_control)
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            })
        {
            return false;
        }
    }
    true
}

fn validate(path: &Path) -> Result<(), String> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(name) if valid_component(name)))
    {
        return Err(t("Invalid file or directory name").into());
    }
    Ok(())
}

fn inspect(path: &Path) -> Result<Stamp, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", project_path_text(path)))?;
    if linked(&meta) || !(meta.is_file() || meta.is_dir()) {
        return Err(t("Linked or special files are not opened").into());
    }
    Ok(Stamp {
        kind: if meta.is_dir() {
            Kind::Directory
        } else {
            Kind::File
        },
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        len: meta.len(),
        #[cfg(windows)]
        wsl_id: None,
    })
}

fn selection_stamp(path: &Path) -> Result<Stamp, String> {
    let stamp = inspect(path)?;
    #[cfg(windows)]
    if crate::git::wsl_location(path).is_some() {
        // The redirector can substitute ctime for a missing creation time.
        // Opening a folder through another alias must not invalidate its ID.
        return Ok(Stamp {
            created: None,
            wsl_id: Some(wsl::file_id(path)?),
            ..stamp
        });
    }
    Ok(stamp)
}

fn resolve(project: &Project, path: &Path, cancel: &Cancel) -> Result<PathBuf, String> {
    validate(path)?;
    let full = project.resolve(path, cancel).map_err(path_error)?;
    // Also validate case-folded spellings and Windows short-name aliases.
    #[cfg(any(windows, target_os = "macos"))]
    {
        let canonical = full.canonicalize().map_err(|e| e.to_string())?;
        let relative = canonical
            .strip_prefix(project.root())
            .map_err(|_| path_error(super::Error::InvalidPath))?;
        validate(relative)?;
    }
    Ok(full)
}

fn changed() -> String {
    t("The selected item changed. Review it and try again.").into()
}

impl Prepared {
    /// For New, source is the target folder, including the project root.
    pub fn read(
        root: &Path,
        source: Entry,
        action: Action,
        cancel: &Cancel,
    ) -> Result<Self, String> {
        if !action.creating() && source.path.as_os_str().is_empty() {
            return Err(t("The project root cannot be modified.").into());
        }
        let project = Project::new(root).map_err(path_error)?;
        #[cfg(windows)]
        wsl::validate_root(root, project.root())?;
        let full = resolve(&project, &source.path, cancel)?;
        let stamp = selection_stamp(&full)?;
        if source.kind != stamp.kind || (action.creating() && source.kind != Kind::Directory) {
            return Err(changed());
        }
        Ok(Self {
            project,
            source,
            stamp,
            action,
        })
    }

    fn check_source(&self, cancel: &Cancel) -> Result<PathBuf, String> {
        let path = resolve(&self.project, &self.source.path, cancel)?;
        let stamp = selection_stamp(&path)?;
        #[cfg(windows)]
        if stamp.wsl_id != self.stamp.wsl_id {
            return Err(changed());
        }
        if stamp != self.stamp
            && (!self.action.creating()
                || stamp.kind != Kind::Directory
                || stamp.created != self.stamp.created)
        {
            return Err(changed());
        }
        Ok(path)
    }

    /// The caller owns the document save gate. Recheck disk state under the
    /// same repository reservation used by checkout and rollback.
    pub fn execute(&self, name: &str, directory: &Path, cancel: &Cancel) -> Result<Change, String> {
        let project = &self.project;
        let _guard = if project
            .root()
            .join(".git")
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            // Read only the reservation key. In WSL, the existing review
            // bridge resolves it without changing Windows Git trust settings.
            let common = crate::git::Repository::new(project.root())
                .common_directory(crate::git::ReadMode::Review, cancel)?;
            let keys = vec![common];
            #[cfg(windows)]
            let keys = wsl::reservation_keys(keys);
            Some(crate::operation_queue::acquire_many(keys, cancel)?)
        } else {
            None
        };
        let source = self.check_source(cancel)?;
        let directory_source = self.source.kind == Kind::Directory;
        if self.action == Action::Delete {
            #[cfg(windows)]
            if crate::git::wsl_location(project.root()).is_some() {
                wsl::execute(self, None, cancel)?;
            } else {
                if directory_source {
                    visit_directory(&source, None, cancel)?;
                }
                self.check_source(cancel)?;
                recycle_item(&source)?;
            }
            #[cfg(not(windows))]
            recycle_item(&source)?;
            return Ok(Change {
                removed: Some(self.source.clone()),
                added: None,
            });
        }
        let parent = if self.action.creating() {
            self.source.path.as_path()
        } else if self.action.transferring() {
            directory
        } else {
            self.source.path.parent().ok_or_else(changed)?
        };
        validate(parent)?;
        let name = if self.action == Action::Move {
            Path::new(self.source.path.file_name().ok_or_else(changed)?)
        } else {
            Path::new(name)
        };
        validate(name)?;
        if name.as_os_str().is_empty()
            || (!self.action.creating() && name.components().count() != 1)
        {
            return Err(t("Invalid file or directory name").into());
        }
        let relative = parent.join(name);
        let destination = project
            .resolve_missing(&relative, cancel)
            .map_err(path_error)?;
        let target_parent = relative.parent().ok_or_else(changed)?;
        let directory = resolve(project, target_parent, cancel).or_else(|e| {
            if !self.action.creating() {
                return Err(e);
            }
            // New File and New Directory also accept a nested relative path.
            let mut current = PathBuf::new();
            for part in target_parent {
                current.push(part);
                let next = project
                    .resolve_missing(&current, cancel)
                    .map_err(path_error)?;
                if let Err(err) = fs::create_dir(next)
                    && err.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(err.to_string());
                }
                resolve(project, &current, cancel)?;
            }
            resolve(project, target_parent, cancel)
        })?;
        if !directory.is_dir() {
            return Err(t("Choose a directory").into());
        }
        if self.action.transferring()
            && directory_source
            && directory
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(source.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err(t("A directory cannot be copied or moved into itself.").into());
        }
        if destination.try_exists().map_err(|e| e.to_string())?
            && !case_only_rename(self.action, &source, &destination)
        {
            return Err(format!(
                "{} {}",
                t("A file or directory already exists at"),
                project_path_text(&destination)
            ));
        }
        check(cancel)?;
        let added = Entry {
            path: relative.clone(),
            kind: match self.action {
                Action::NewDirectory => Kind::Directory,
                Action::NewFile => Kind::File,
                _ => self.source.kind,
            },
        };
        #[cfg(windows)]
        if self.action == Action::Copy && crate::git::wsl_location(project.root()).is_some() {
            wsl::execute(self, Some(&relative), cancel)?;
            return Ok(Change {
                removed: None,
                added: Some(added),
            });
        }
        match self.action {
            Action::NewFile => {
                fs::File::create_new(&destination).map_err(|e| e.to_string())?;
            }
            Action::NewDirectory => fs::create_dir(&destination).map_err(|e| e.to_string())?,
            Action::Copy => {
                let staging = stage_copy(&source, &directory, directory_source, cancel)?;
                self.check_source(cancel)?;
                resolve(project, target_parent, cancel)?;
                staging.publish(&destination)?;
            }
            Action::Move | Action::Rename => {
                if directory_source {
                    visit_directory(&source, None, cancel)?;
                }
                self.check_source(cancel)?;
                resolve(project, target_parent, cancel)?;
                move_new(&source, &destination).map_err(|e| e.to_string())?;
            }
            Action::Delete => unreachable!(),
        }
        Ok(Change {
            removed: matches!(self.action, Action::Move | Action::Rename)
                .then(|| self.source.clone()),
            added: Some(added),
        })
    }
}

fn stage_copy(
    source: &Path,
    directory: &Path,
    folder: bool,
    cancel: &Cancel,
) -> Result<Staging, String> {
    let staging = Staging::new(directory, folder)?;
    if folder {
        visit_directory(source, Some(&staging.path), cancel)?;
    } else {
        write_copy(source, &staging.path, cancel)?;
    }
    Ok(staging)
}

fn case_only_rename(action: Action, source: &Path, destination: &Path) -> bool {
    cfg!(windows)
        && action == Action::Rename
        && source != destination
        && source
            .canonicalize()
            .is_ok_and(|s| destination.canonicalize().is_ok_and(|d| d == s))
}

/// Only retain the active chain of iterators. Never use the visible tree for
/// filesystem operations: it excludes hidden entries and paginates directories.
fn visit_directory(source: &Path, target: Option<&Path>, cancel: &Cancel) -> Result<(), String> {
    let mut stack = vec![fs::read_dir(source).map_err(|e| e.to_string())?];
    while let Some(entries) = stack.last_mut() {
        check(cancel)?;
        let Some(item) = entries.next() else {
            stack.pop();
            continue;
        };
        let item = item.map_err(|e| e.to_string())?;
        let path = item.path();
        if !valid_component(&item.file_name()) {
            return Err(format!(
                "{} {}",
                t("Cannot modify a folder containing Git metadata."),
                project_path_text(&path)
            ));
        }
        let kind = inspect(&path)?.kind;
        if let Some(target) = target {
            let dest = target.join(path.strip_prefix(source).map_err(|e| e.to_string())?);
            if kind == Kind::Directory {
                fs::create_dir(dest).map_err(|e| e.to_string())?;
            } else {
                write_copy(&path, &dest, cancel)?;
            }
        }
        if kind == Kind::Directory {
            stack.push(fs::read_dir(&path).map_err(|e| e.to_string())?);
        }
    }
    Ok(())
}

fn write_copy(source: &Path, target: &Path, cancel: &Cancel) -> Result<(), String> {
    let stamp = inspect(source)?;
    let mut out = fs::File::create_new(target).map_err(|e| e.to_string())?;
    crate::file_save::copy_stream(source, &mut out, cancel).map_err(|e| match e {
        crate::file_save::Error::Io(error) => error.to_string(),
        crate::file_save::Error::Project(error) => path_error(error),
        _ => changed(),
    })?;
    if inspect(source)? != stamp {
        return Err(changed());
    }
    #[cfg(unix)]
    out.set_permissions(
        fs::metadata(source)
            .map_err(|e| e.to_string())?
            .permissions(),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Only the randomly named directory created here is ever cleaned up. An
/// external creator who wins the final no-replace rename keeps their file.
struct Staging {
    container: PathBuf,
    path: PathBuf,
}

impl Staging {
    fn new(parent: &Path, folder: bool) -> Result<Self, String> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let container = parent.join(format!(".plico-copy-{:032x}", u128::from_le_bytes(random)));
        fs::create_dir(&container).map_err(|e| e.to_string())?;
        let staging = Self {
            path: container.join("item"),
            container,
        };
        if folder {
            fs::create_dir(&staging.path).map_err(|e| e.to_string())?;
        }
        Ok(staging)
    }
    fn publish(&self, target: &Path) -> Result<(), String> {
        move_new(&self.path, target).map_err(|e| e.to_string())
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.container);
    }
}

#[cfg(windows)]
fn move_new(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    // No MOVEFILE_REPLACE_EXISTING and no cross-volume copy/delete fallback.
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            wide(source).as_ptr(),
            wide(target).as_ptr(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_new(source: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE).map_err(Into::into)
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn move_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn recycle_item(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        recycle::send(path)
            .map_err(|e| format!("{} {e}", t("Could not move the item to the Recycle Bin.")))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(t("Could not move the item to the Recycle Bin.").into())
    }
}
