use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "plico-file-ops-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn prepare(&self, file: &str, action: Action) -> Prepared {
        let kind = if self.0.join(file).is_dir() {
            Kind::Directory
        } else {
            Kind::File
        };
        Prepared::read(
            &self.0,
            Entry {
                path: file.into(),
                kind,
            },
            action,
            &Cancel::default(),
        )
        .unwrap()
    }
    fn run(&self, file: &str, action: Action, name: &str, target: &str) -> Result<Change, String> {
        self.prepare(file, action)
            .execute(name, Path::new(target), &Cancel::default())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn moving_a_file_keeps_the_index_and_commit_intact() {
    let f = Fixture::new();
    let remote = Fixture::new();
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let output = command.current_dir(&f.0).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["init", "-q", "--bare", remote.0.to_str().unwrap()]);
    git(&["remote", "add", "origin", remote.0.to_str().unwrap()]);
    fs::write(f.0.join("tracked"), "base").unwrap();
    git(&["add", "tracked"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "base",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    fs::write(f.0.join("tracked"), "staged").unwrap();
    git(&["add", "tracked"]);
    let index = git(&["ls-files", "-s"]);
    let index_bytes = fs::read(f.0.join(".git/index")).unwrap();
    fs::write(f.0.join("tracked"), "working").unwrap();
    f.run("", Action::NewDirectory, "dest", "").unwrap();
    f.run("tracked", Action::Move, "", "dest").unwrap();
    assert_eq!(fs::read(f.0.join("dest/tracked")).unwrap(), b"working");
    assert_eq!(fs::read(f.0.join(".git/index")).unwrap(), index_bytes);
    assert_eq!(git(&["ls-files", "-s"]), index);
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn create_copy_move_rename_and_conflict_keep_disk_bytes() {
    let f = Fixture::new();
    f.run("", Action::NewFile, "src/中文.bin", "").unwrap();
    let bytes = [0, 255, b'\r', b'\n', 42];
    fs::write(f.0.join("src/中文.bin"), bytes).unwrap();
    f.run("src/中文.bin", Action::Copy, "copy.bin", "src")
        .unwrap();
    assert!(
        f.run("src/中文.bin", Action::Copy, "copy.bin", "src")
            .is_err()
    );
    let conflict = f
        .run("src/中文.bin", Action::Rename, "copy.bin", "")
        .unwrap_err();
    assert!(conflict.ends_with("copy.bin"));
    assert!(!conflict.contains(r"\\?\"));
    f.run("", Action::NewDirectory, "out", "").unwrap();
    f.run("src/copy.bin", Action::Move, "", "out").unwrap();
    f.run("out/copy.bin", Action::Rename, "renamed.bin", "")
        .unwrap();
    assert!(!f.0.join("src/copy.bin").exists());
    for path in ["src/中文.bin", "out/renamed.bin"] {
        assert_eq!(fs::read(f.0.join(path)).unwrap(), bytes);
    }
}

#[test]
fn recursive_copy_includes_hidden_entries_and_empty_folders_without_following_links() {
    let f = Fixture::new();
    f.run("", Action::NewDirectory, "a/b/empty", "").unwrap();
    fs::write(f.0.join("a/b/generated.pyc"), b"hidden").unwrap();
    f.run("a", Action::Copy, "copied", "").unwrap();
    assert!(f.0.join("copied/b/empty").is_dir());
    assert_eq!(
        fs::read(f.0.join("copied/b/generated.pyc")).unwrap(),
        b"hidden"
    );
    f.run("copied", Action::Move, "", "a").unwrap();
    f.run("a/copied", Action::Rename, "renamed", "").unwrap();
    assert!(f.0.join("a/renamed/b/empty").is_dir());
    for action in [Action::Copy, Action::Move] {
        assert!(f.run("a", action, "copy", "a/b").is_err());
    }
    fs::create_dir(f.0.join("a/b/.git")).unwrap();
    assert!(f.run("a", Action::Copy, "again", "").is_err());
    assert!(f.run("a", Action::Rename, "moved", "").is_err());
    assert!(!f.0.join("again").exists());
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
}

#[test]
fn reject_root_traversal_stale_confirmation_and_cancelled_copy() {
    let f = Fixture::new();
    assert!(
        Prepared::read(
            &f.0,
            Entry {
                path: PathBuf::new(),
                kind: Kind::Directory
            },
            Action::Delete,
            &Cancel::default()
        )
        .is_err()
    );
    for path in [
        "../outside",
        "test/../outside",
        ".git/config",
        "/absolute",
        "folder/.git",
    ] {
        assert!(f.run("", Action::NewFile, path, "").is_err());
    }
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
    f.run("", Action::NewFile, "test", "").unwrap();
    let rename = f.prepare("test", Action::Rename);
    fs::write(f.0.join("test"), b"replacement").unwrap();
    assert!(
        rename
            .execute("different", Path::new(""), &Cancel::default())
            .is_err()
    );
    let copy = f.prepare("test", Action::Copy);
    let cancel = Cancel::default();
    cancel.cancel();
    assert!(copy.execute("different", Path::new(""), &cancel).is_err());
    assert!(!f.0.join("different").exists());
    assert_eq!(fs::read(f.0.join("test")).unwrap(), b"replacement");
}

#[test]
fn a_destination_created_during_copy_is_never_replaced() {
    let f = Fixture::new();
    let target = f.0.join("target");
    {
        let staging = Staging::new(&f.0, false).unwrap();
        fs::write(&staging.path, b"copy").unwrap();
        fs::write(&target, b"external").unwrap();
        assert!(staging.publish(&target).is_err());
    }
    assert_eq!(fs::read(&target).unwrap(), b"external");
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
}

#[cfg(any(unix, windows))]
#[test]
fn symlink_and_linked_destination_are_not_followed() {
    let f = Fixture::new();
    let other = Fixture::new();
    fs::create_dir(f.0.join("tree")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other.0, f.0.join("tree/escape")).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd.exe")
            .creation_flags(0x08000000)
            .args(["/d", "/c", "mklink", "/J"])
            .arg(f.0.join("tree").join("escape"))
            .arg(&other.0)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert!(f.run("", Action::NewFile, "tree/escape/x", "").is_err());
    assert!(f.run("tree", Action::Copy, "copy", "").is_err());
    assert!(f.run("tree", Action::Rename, "renamed", "").is_err());
    assert!(!other.0.join("x").exists());
    assert!(!f.0.join("copy").exists());
}

#[cfg(windows)]
#[test]
fn windows_aliases_and_device_names_are_rejected() {
    let f = Fixture::new();
    for path in [
        ".GIT/config",
        "git./file",
        "CON.txt",
        "reserved:stream",
        "folder /.git",
        "LPT1",
    ] {
        assert!(
            f.run("", Action::NewFile, path, "").is_err(),
            "unexpected success for {path}"
        );
    }
    f.run("", Action::NewFile, "test.txt", "").unwrap();
    f.run("test.txt", Action::Rename, "Test.txt", "").unwrap();
    assert_eq!(
        fs::read_dir(&f.0)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .file_name(),
        "Test.txt"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires a dedicated WSL sticky directory fixture owned by another user"]
fn wsl_project_operations_reject_sticky_parent_before_removing_children() {
    let root = PathBuf::from(std::env::var_os("PLICO_PROJECT_WSL_STICKY_FIXTURE").unwrap());
    let (_, path) = crate::git::wsl_location(&root).unwrap();
    let id = path
        .strip_prefix("/tmp/plico-project-operations-sticky.")
        .unwrap();
    assert!(!id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric()));
    // Only exercise an explicitly provisioned disposable directory with a
    // single sentinel. A writable parent alone is not proof of delete rights.
    let entry = Entry {
        path: "shared/protected".into(),
        kind: Kind::Directory,
    };
    let folder = root.join(&entry.path);
    let sentinel = folder.join("after.txt");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(fs::read(&sentinel).unwrap(), b"marker\n");
    let cancel = Cancel::default();
    let delete = Prepared::read(&root, entry, Action::Delete, &cancel).unwrap();
    let err = delete.execute("", Path::new(""), &cancel).unwrap_err();
    assert!(
        err.contains("Errno 1]") && err.contains("protected"),
        "{err}"
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"marker\n");
}

#[cfg(windows)]
#[test]
#[ignore = "requires a dedicated WSL /tmp/plico-project-operations-* fixture"]
fn wsl_project_operations() {
    use std::os::windows::process::CommandExt;
    let first = PathBuf::from(std::env::var_os("PLICO_PROJECT_WSL_FIXTURE").unwrap());
    let (distro, root) = crate::git::wsl_location(&first).unwrap();
    assert!(root.starts_with("/tmp/plico-project-operations-"));
    let second = PathBuf::from(format!(r"\\wsl$\{distro}{}", root.replace('/', "\\")));
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).unwrap();
    let scratch = format!("probe-{:016x}", u64::from_le_bytes(suffix));
    let run = |base: &Path, source: &str, action, name, directory: &str| {
        let kind = if base.join(source).is_dir() {
            Kind::Directory
        } else {
            Kind::File
        };
        let item = Entry {
            path: source.into(),
            kind,
        };
        let cancel = Cancel::default();
        Prepared::read(base, item, action, &cancel)?.execute(name, Path::new(directory), &cancel)
    };
    let index = fs::read(first.join(".git/index")).unwrap();
    let base = first.join(&scratch);
    run(&first, "", Action::NewDirectory, &scratch, "").unwrap();
    run(&second, &scratch, Action::NewFile, "text.txt", "").unwrap();
    for name in ["Case", "case", "run.sh", "private"] {
        run(&first, name, Action::Copy, name, &scratch).unwrap();
        assert_eq!(
            fs::read(first.join(name)).unwrap(),
            fs::read(base.join(name)).unwrap()
        );
    }
    let output = std::process::Command::new("wsl.exe")
        .creation_flags(0x08000000)
        .env_remove("WSLENV")
        .args(["-d", &distro, "--cd", "/", "--exec", "/usr/bin/env", "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin", "LANG=C.UTF-8",
            "python3", "-ISB", "-c",
            "import os,sys; os.chdir(sys.argv[1]); assert [os.stat(f).st_mode & 0o777 for f in ('run.sh','private')] == [0o750,0o600]",
            &format!("{root}/{scratch}")])
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        run(
            &first,
            &format!("{scratch}/case"),
            Action::Rename,
            "Case",
            ""
        )
        .is_err()
    );
    assert!(run(&first, "src", Action::Copy, "escape", &scratch).is_err());
    assert!(run(&first, "case", Action::Copy, "out", "outside").is_err());
    assert!(run(&second, "case", Action::Copy, "out", "unwritable").is_err());
    assert!(run(&second, "case", Action::Copy, "out", r"\\wsl$\other\tmp").is_err());
    assert!(!base.join("escape").exists());
    assert_eq!(fs::read(base.join("case")).unwrap(), b"case");
    assert_eq!(fs::read(base.join("Case")).unwrap(), b"Case");
    run(
        &second,
        &format!("{scratch}/text.txt"),
        Action::Rename,
        "TEXT.txt",
        "",
    )
    .unwrap();
    run(&second, &scratch, Action::NewDirectory, "folder", "").unwrap();
    run(
        &first,
        &format!("{scratch}/TEXT.txt"),
        Action::Move,
        "",
        &format!("{scratch}/folder"),
    )
    .unwrap();
    run(
        &second,
        &format!("{scratch}/folder"),
        Action::Copy,
        "clone",
        &scratch,
    )
    .unwrap();
    assert!(base.join("clone/TEXT.txt").is_file());
    // Only explicitly selected, freshly created probes are removed. No UNC cleanup.
    run(
        &first,
        &format!("{scratch}/clone/TEXT.txt"),
        Action::Delete,
        "",
        "",
    )
    .unwrap();
    assert!(!base.join("clone/TEXT.txt").exists());
    assert!(base.join("folder/TEXT.txt").is_file());
    run(&second, &scratch, Action::Delete, "", "").unwrap();
    assert!(!base.exists());
    assert_eq!(fs::read(second.join(".git/index")).unwrap(), index);
}
