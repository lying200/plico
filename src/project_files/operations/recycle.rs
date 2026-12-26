//! Windows Shell recycle, with no permanent-delete fallback.
use super::project_path_text;
use std::path::{Component, Path, Prefix};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Shell::{
            FOF_NO_CONNECTED_ELEMENTS, FOF_NOERRORUI, FOF_NORECURSEREPARSE, FOF_SILENT,
            FOF_WANTNUKEWARNING, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation,
            IFileOperation, IShellItem, SHCreateItemFromParsingName, SHQUERYRBINFO,
            SHQueryRecycleBinW,
        },
    },
    core::HSTRING,
};

pub(super) fn send(path: &Path) -> Result<(), String> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(project_path_text(path));
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(project_path_text(path));
    };
    let volume = HSTRING::from(format!("{}:\\", drive as char));
    // The shell namespace uses a drive path, unlike the verbatim paths
    // returned by Rust's canonicalize. Do not round-trip through lossy text.
    let plain: std::path::PathBuf = std::iter::once(format!("{}:\\", drive as char).into())
        .chain(
            path.components()
                .skip(2)
                .map(|part| part.as_os_str().to_owned()),
        )
        .collect::<std::path::PathBuf>();
    // An executor thread may already belong to an MTA. Only this short-lived
    // worker owns the STA and all its COM objects.
    std::thread::Builder::new()
        .spawn(move || -> windows::core::Result<bool> {
            struct Apartment;
            impl Drop for Apartment {
                fn drop(&mut self) {
                    unsafe { CoUninitialize() }
                }
            }
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let _apartment = Apartment;
                let mut info = SHQUERYRBINFO {
                    cbSize: size_of::<SHQUERYRBINFO>() as u32,
                    ..Default::default()
                };
                SHQueryRecycleBinW(&volume, &mut info)?;
                let item: IShellItem =
                    SHCreateItemFromParsingName(&HSTRING::from(plain.as_path()), None)?;
                let op: IFileOperation =
                    CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
                // Never auto-answer a warning that the shell cannot recycle this item.
                op.SetOperationFlags(
                    FOFX_RECYCLEONDELETE
                        | FOF_WANTNUKEWARNING
                        | FOF_NO_CONNECTED_ELEMENTS
                        | FOF_NORECURSEREPARSE
                        | FOF_SILENT
                        | FOF_NOERRORUI
                        | FOFX_EARLYFAILURE,
                )?;
                op.DeleteItem(&item, None)?;
                op.PerformOperations()?;
                Ok(!op.GetAnyOperationsAborted()?.as_bool())
            }
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| project_path_text(path))?
        .map_err(|e| e.to_string())
        .and_then(|done| {
            if done {
                Ok(())
            } else {
                Err(project_path_text(path))
            }
        })
}
