use super::*;
use std::{
    cell::RefCell,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "plico-search-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn prunes_before_opening_even_without_ignore_files() {
    let f = Fixture::new();
    for dir in [
        ".git",
        "node_modules",
        "packages/a/b/node_modules",
        "web/generated",
        "web/old-cache",
        "web/out",
        "web/.git",
    ] {
        f.write(&format!("{dir}/nested/match.js"), "needle");
    }
    for path in [
        "node_modules_extra/a",
        "node_modules.js",
        "中文 空格/untracked.rs",
        "web/ok.txt",
        "web/skip.map",
    ] {
        f.write(path, "header\r\nNEEDLE\r\n");
    }
    let seen = RefCell::new(vec![]);
    let results = run(
        &f.0,
        "needle",
        "generated, web/old-*, *.map, web/out/**",
        &Cancel::default(),
        |p| {
            seen.borrow_mut()
                .push(p.strip_prefix(&f.0).unwrap().to_owned());
        },
    )
    .unwrap();
    let mut seen = seen.into_inner();
    seen.sort();
    let mut expected = [
        "",
        "packages",
        "packages/a",
        "packages/a/b",
        "web",
        "中文 空格",
        "node_modules_extra",
        "node_modules_extra/a",
        "node_modules.js",
        "中文 空格/untracked.rs",
        "web/ok.txt",
    ]
    .map(PathBuf::from);
    expected.sort();
    assert_eq!(seen, expected);
    assert_eq!(results.hits.len(), 4);
    assert!(
        results
            .hits
            .iter()
            .all(|r| r.line == 1 && r.text == "NEEDLE")
    );
}

#[test]
fn nested_ignore_rules_and_negation_apply_before_read() {
    let f = Fixture::new();
    f.write(".git/info/exclude", "local/\n");
    f.write(".gitignore", "*.log\n!node_modules/\n");
    f.write("src/.gitignore", "tmp/\n!keep.log\n");
    for path in [
        "src/keep.log",
        "src/other.log",
        "src/tmp/file",
        "local/file",
        "node_modules/file",
        "tmp/file",
    ] {
        f.write(path, "match")
    }
    let r = run(&f.0, "match", "", &Cancel::default(), |p| {
        assert!(
            !["src/tmp", "local", "src/other.log", "node_modules"]
                .iter()
                .any(|name| p.ends_with(name))
        );
    })
    .unwrap();
    assert_eq!(r.hits.len(), 2);
    assert!(r.hits.iter().any(|r| r.path == Path::new("src/keep.log")));
}

#[test]
fn bounds_binary_long_lines_and_dense_matches() {
    let f = Fixture::new();
    f.write("binary", b"a.b\0");
    f.write("invalid", b"a.b\xff");
    f.write("large", "a.b");
    fs::File::options()
        .write(true)
        .open(f.0.join("large"))
        .unwrap()
        .set_len(FILE_LIMIT as u64 + 1)
        .unwrap();
    f.write(
        "source",
        format!("axb\n{}a.b{}\na.b a.b", "中".repeat(1000), "x".repeat(500)),
    );
    let r = search(&f.0, "a.b", "", &Cancel::default()).unwrap();
    assert_eq!(r.hits.len(), 2);
    assert_eq!(r.hits[0].text.chars().count(), WIDTH);
    assert_eq!(&r.hits[0].text[r.hits[0].matched.clone()], "a.b");
    assert_eq!(r.hits[0].context, ["axb", "", "a.b a.b"]);
    assert_eq!(r.hits[1].occurrences, 2);
    assert_eq!(r.hits[1].context[1], "中".repeat(CONTEXT_BYTES / 3));
    f.write("source", "a.b\n".repeat(ROWS + 1));
    let r = search(&f.0, "a.b", "", &Cancel::default()).unwrap();
    assert_eq!(r.hits.len(), ROWS);
    assert!(r.truncated);
    assert!(r.hits.iter().all(|hit| hit.context.len() <= CONTEXT_LINES));
    assert_eq!(r.hits[100].context_start, 100 - CONTEXT_LINES / 2);
}

#[test]
fn preview_stays_with_the_hit_across_empty_lines_and_file_changes() {
    let f = Fixture::new();
    f.write("a", "top\r\n\r\nfind\r\nend\r\n");
    let results = search(&f.0, "find", "", &Cancel::default()).unwrap();
    f.write("a", "changed");
    let hit = &results.hits[0];
    assert_eq!(hit.line, 2);
    assert_eq!(hit.context_start, 0);
    assert_eq!(hit.context, ["top", "", "", "end", ""]);
    assert_eq!(hit.text, "find");
}

#[test]
fn cancellation_empty_and_errors() {
    let f = Fixture::new();
    f.write("a", "found");
    let cancel = Cancel::default();
    assert!(
        run(&f.0, "", "", &cancel, |_| panic!())
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(search(&f.0, "none", "", &cancel).unwrap().hits.is_empty());
    assert!(search(&f.0.join("gone"), "found", "", &cancel).is_err());
    assert!(run(&f.0, "found", "", &cancel, |_| cancel.cancel()).is_err());
    assert!(search(&f.0, "found", "", &cancel).is_err());
}

#[cfg(any(unix, windows))]
#[test]
fn linked_directories_are_not_visited() {
    let f = Fixture::new();
    let outside = Fixture::new();
    outside.write("outside", "needle");
    let link = f.0.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside.0, &link).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        assert!(
            std::process::Command::new("cmd.exe")
                .creation_flags(0x08000000)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(&outside.0)
                .status()
                .unwrap()
                .success()
        );
    }
    let r = run(&f.0, "needle", "", &Cancel::default(), |p| {
        assert_eq!(p, f.0)
    })
    .unwrap();
    assert!(r.hits.is_empty());
    fs::remove_dir(&link)
        .or_else(|_| fs::remove_file(link))
        .unwrap();
}
