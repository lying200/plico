//! The Windows redirector cannot preserve POSIX mode bits when copying and
//! does not provide the Windows Recycle Bin. Keep this one-shot helper separate
//! from the read-only Git connection. Only user-confirmed requests reach it.
use super::*;
use crate::{git::wsl_location, process_tree::ProcessTree};
use std::{
    io::{BufRead, BufReader, Write},
    path::Prefix,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, UNIX_EPOCH},
};

pub(super) fn validate_root(root: &Path, canonical: &Path) -> Result<(), String> {
    let server = |p: &Path| {
        matches!(p.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(name, _) | Prefix::VerbatimUNC(name, _)
                if name.eq_ignore_ascii_case("wsl$") || name.eq_ignore_ascii_case("wsl.localhost")))
    };
    if (server(root) || server(canonical))
        && (wsl_location(root).is_none() || wsl_location(root) != wsl_location(canonical))
    {
        return Err(path_error(super::super::Error::InvalidPath));
    }
    Ok(())
}

pub(super) fn reservation_keys(mut keys: Vec<PathBuf>) -> Vec<PathBuf> {
    // A second project window on the other spelling must wait for this one.
    if wsl_location(&keys[0]).is_some() {
        keys.push(crate::recent_projects::identity(&keys[0]).into());
    }
    keys
}

pub(super) fn file_id(path: &Path) -> Result<u64, String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|error| error.to_string())?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok((u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow))
}

pub(super) fn execute(
    prepared: &Prepared,
    target: Option<&Path>,
    cancel: &Cancel,
) -> Result<(), String> {
    let (distro, root) = wsl_location(prepared.project.root()).ok_or_else(changed)?;
    let operation = match (prepared.action, target) {
        (Action::Copy, Some(_)) => "copy",
        (Action::Delete, None) => "delete",
        _ => return Err(changed()),
    };
    let relative = |p: &Path| p.to_str().map(|s| s.replace('\\', "/")).ok_or_else(changed);
    let modified = prepared
        .stamp
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|delta| (delta.as_nanos() / 100) as u64);
    let input = serde_json::to_string(&(
        operation,
        root,
        relative(&prepared.source.path)?,
        target.map(relative).transpose()?,
        prepared.source.kind == Kind::Directory,
        prepared.stamp.len,
        modified,
    ))
    .map_err(|err| err.to_string())?;
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?).join("System32");
    let mut command = Command::new(system.join("wsl.exe"));
    command
        .current_dir(&system)
        .env_remove("WSLENV")
        .args([
            "--distribution",
            &distro,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin",
            "LANG=C.UTF-8",
            "python3",
            "-I",
            "-B",
            "-S",
            "-c",
            include_str!("wsl.py"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    check(cancel)?;
    let mut tree = ProcessTree::spawn(&mut command).map_err(|e| e.to_string())?;
    let mut writer = tree.child.stdin.take().unwrap();
    let reader = BufReader::new(tree.child.stdout.take().unwrap());
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        for line in reader.lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    writeln!(writer, "{input}").map_err(|err| err.to_string())?;
    // Revalidate in Windows once Linux has checked the complete subtree.
    // No cancellation after dispatch: a completed change must reach the UI.
    let result = (|| {
        let mut dispatched = false;
        loop {
            match recv.recv_timeout(Duration::from_millis(30)) {
                Ok(line) if line == "ready" && !dispatched => {
                    prepared.check_source(cancel)?;
                    if let Some(parent) = target.and_then(Path::parent) {
                        resolve(&prepared.project, parent, cancel)?;
                    }
                    check(cancel)?;
                    writeln!(writer, "apply").map_err(|err| err.to_string())?;
                    dispatched = true;
                }
                Ok(line) if line == "done" && dispatched => return Ok(()),
                Ok(line)
                    if dispatched
                        && prepared.action == Action::Delete
                        && line.starts_with("partial:") =>
                {
                    return Err(format!(
                        "{} {}",
                        t("Some items have already been deleted."),
                        line.trim_start_matches("partial:")
                    ));
                }
                Ok(error) => return Err(error),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !dispatched {
                        check(cancel)?;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(t(
                        "WSL file operation failed (requires Python 3 in the distribution).",
                    )
                    .into());
                }
            }
        }
    })();
    // Close the pipe before tearing down the job. The staging owner can
    // unwind its private temporary folder when a recheck or cancellation fails.
    drop(writer);
    if result.is_err() {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(3) && matches!(tree.child.try_wait(), Ok(None))
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    result
}
