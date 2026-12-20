use super::*;
use crate::{
    git::LogFilter,
    history::{FilteredLocation, locate, locate_filtered},
};
use std::process::Command;

const NAME: &str = "示例 file.rs";

fn check(root: &Path) {
    let path = Path::new(NAME);
    let token = Cancel::default();
    let baseline = fs::read(root.join(path)).unwrap();
    let query = |row| lookup(root, path, &baseline, row, &token).unwrap();
    let (first, second) = (query(0), query(1));
    eprintln!("{first:?} {second:?}");
    let Attribution::Commit {
        id: alice,
        author,
        summary,
        ..
    } = first
    else {
        panic!()
    };
    assert_eq!((author.as_str(), summary.as_str()), ("Alice", "Add sample"));
    let Attribution::Commit {
        id: bob,
        author,
        summary,
        ..
    } = second
    else {
        panic!()
    };
    assert_eq!((author.as_str(), summary.as_str()), ("Bob", "Update value"));
    assert_eq!(*bob.root, root);
    let target = diff_target(&bob, path, &token).unwrap();
    assert_eq!(target.identity().repository, root);
    assert_eq!(target.identity().revision.as_ref(), Some(&bob.hash));
    assert_eq!(target.identity().path, path);
    let snapshot = load(root, path, &token).unwrap();
    let rows = snapshot
        .map(std::str::from_utf8(&baseline).unwrap(), &token)
        .unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1].as_ref().unwrap().id, bob);
    let reused = revalidate(root, path, &token, Some(snapshot.clone())).unwrap();
    assert!(Arc::ptr_eq(&reused, &snapshot));
    assert!(matches!(query(3), Attribution::Commit{id,..} if id==alice));
    assert_eq!(query(4), Attribution::NoLine);
    let repo = Repository::new(root);
    let roots = vec![bob.hash.clone()];
    let page = locate(&repo, &roots, &alice.hash, 1, &token)
        .unwrap()
        .unwrap();
    assert_eq!((page.offset, page.selected), (1, 0));
    let filter = LogFilter {
        text: "Update value".into(),
        ..Default::default()
    };
    assert!(matches!(
        locate_filtered(&repo, &roots, &alice.hash, 1, &filter, &token).unwrap(),
        FilteredLocation::Hidden
    ));
    assert!(matches!(
        locate_filtered(&repo, &roots, &bob.hash, 1, &filter, &token).unwrap(),
        FilteredLocation::Found(_)
    ));
    token.cancel();
    assert!(lookup(root, path, &baseline, 1, &token).is_err());
}

#[test]
#[ignore = "Set PLICO_LINE_FIXTURE to the independent two-commit reference repository"]
fn reference_fixture() {
    use crate::project_log::{self, navigation};
    let root = std::path::PathBuf::from(std::env::var_os("PLICO_LINE_FIXTURE").unwrap());
    check(&root);
    // Optional second clone of the same two commits. The hash alone is
    // ambiguous, even after paging through the combined Log.
    if let Some(other) = std::env::var_os("PLICO_LINE_SECOND_ROOT") {
        let token = Cancel::default();
        let queries = [other.into(), root.clone()].map(|path| project_log::Query {
            repository: Repository::new(path),
            branches: vec![],
            filter: None,
        });
        let bytes = fs::read(root.join(NAME)).unwrap();
        let Attribution::Commit { id, .. } =
            lookup(&root, Path::new(NAME), &bytes, 0, &token).unwrap()
        else {
            panic!()
        };
        let scope = project_log::read(&queries, 1, &token).unwrap().scope;
        assert_eq!(scope.roots.len(), 2);
        let navigation::Location::Found(located) =
            navigation::locate(scope, &id, 1, &token).unwrap()
        else {
            panic!()
        };
        assert_eq!(located.read.page.entries[located.selected].identity(), id);
    }
}

#[test]
fn local_lines_and_nested_worktrees() {
    let dir = std::env::temp_dir().join(format!(
        "plico-line-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let root = dir.join("child");
    fs::create_dir(&root).unwrap();
    let file = root.join(NAME);
    let path = Path::new("child").join(NAME);
    let token = Cancel::default();
    let query = |row| lookup(&dir, &path, &fs::read(&file).unwrap(), row, &token).unwrap();
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let result = command
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.join("no-config"))
            .args([
                "-c",
                "user.name=Bob",
                "-c",
                "user.email=bob@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let first = "one\r\ntwo\r\nthree\r\nfour";
    let second = "one\r\ntwo!\r\nthree\r\nfour";
    fs::write(&file, first).unwrap();
    assert_eq!(query(0), Attribution::OutsideRepository);
    git(&["init", "-b", "main"]);
    assert_eq!(query(0), Attribution::Untracked);
    git(&["add", "--", NAME]);
    assert_eq!(query(0), Attribution::Uncommitted);
    git(&[
        "commit",
        "--author=Alice <alice@example.invalid>",
        "-m",
        "Add sample",
    ]);
    fs::write(&file, second).unwrap();
    let old = load(&dir, &path, &token).unwrap();
    git(&["commit", "-am", "Update value"]);
    let updated = revalidate(&dir, &path, &token, Some(old.clone())).unwrap();
    assert_ne!(old.head, updated.head);
    check(&root);
    assert!(matches!(query(1),Attribution::Commit{id,..} if *id.root==root));
    fs::write(&file, format!("inserted\r\n{second}\r\n")).unwrap();
    assert_eq!(
        lookup(&dir, &path, second.as_bytes(), 1, &token).unwrap(),
        Attribution::Changed
    );
    assert_eq!(query(0), Attribution::Uncommitted);
    assert!(matches!(query(2),Attribution::Commit{author,..} if author=="Bob"));
    assert_eq!(query(5), Attribution::NoLine);
    let large = (1..=4096)
        .map(|n| format!("line {n}\n"))
        .collect::<String>();
    fs::write(root.join("多行 file.rs"), &large).unwrap();
    git(&["add", "--", "多行 file.rs"]);
    assert_eq!(
        load(&root, Path::new("多行 file.rs"), &token).unwrap_err(),
        "Uncommitted changes"
    );
    git(&["commit", "-m", "many rows"]);
    let many = load(&root, Path::new("多行 file.rs"), &token).unwrap();
    let rows = many
        .map(
            &large
                .replace("line 100\n", "new\nline 100\n")
                .replace("line 2600\n", ""),
            &token,
        )
        .unwrap();
    assert_eq!(rows.len(), 4096);
    assert!(rows[99].is_none());
    assert_eq!(rows.iter().flatten().count(), 4095);
    assert!(Arc::ptr_eq(
        rows[0].as_ref().unwrap(),
        rows[4095].as_ref().unwrap()
    ));
    assert!(many.map(&"x\n".repeat(50_001), &token).is_err());
    fs::write(root.join(".gitattributes"), "*.rs filter=unspecified\n").unwrap();
    assert!(
        lookup(&dir, &path, &fs::read(&file).unwrap(), 1, &token)
            .unwrap_err()
            .contains("filtered")
    );
    fs::remove_file(&file).unwrap();
    assert!(lookup(&dir, &path, b"", 0, &token).is_err());
    assert!(lookup(&root, Path::new("../outside"), b"", 0, &token).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mappings_follow_insert_delete_replace_and_repeated_commits() {
    let repo = Repository::new(".");
    let id = "a".repeat(40);
    let raw = format!(
        "{id} 1 1 4\nauthor Alice\nauthor-mail <a@test>\nauthor-time 1\nsummary test\nfilename file\n\tone\n{id} 2 2\n\ttwo\n{id} 3 3\n\tthree\n{id} 4 4\n\tfour\n"
    );
    let token = Cancel::default();
    let read = |s: &str| parse(&repo, s.as_bytes(), &id, Path::new("file"), &token);
    assert!(read(&raw.repeat(2)).is_err());
    assert!(read(&raw.replace("2 2", "2 3")).is_err());
    let map = read(&raw).unwrap();
    let rows = map
        .map("one\ninserted\ntwo\nchanged\nfour", &token)
        .unwrap();
    assert!(rows[1].is_none() && rows[3].is_none());
    assert!(Arc::ptr_eq(
        rows[0].as_ref().unwrap(),
        rows[4].as_ref().unwrap()
    ));
    assert_eq!(rows[2].as_ref().unwrap().email, "<a@test>");
    assert!(
        map.map("two\nfour\n", &token)
            .unwrap()
            .iter()
            .all(Option::is_some)
    );
    token.cancel();
    assert!(map.map("two", &token).is_err());
}
