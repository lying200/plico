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
fn project_exclusions_are_shared_but_temporary_patterns_are_local() {
    let f = Fixture::new();
    let other = Fixture::new();
    for dir in ["生成 目录", "src", "test", "web/out", "node_modules"] {
        f.write(&format!("{dir}/Demo.rs"), "needle");
    }
    f.write("web/Demo.map", "needle");
    other.write("生成 目录/Demo.rs", "needle");
    let rules = r"生成 目录, web\out\**, *.map";
    let cancel = Cancel::default();
    exclusions::save(&f.0, rules).unwrap();
    assert_eq!(exclusions::load(&f.0).unwrap(), rules);
    assert!(exclusions::load(&other.0).unwrap().is_empty());
    let text = run(&f.0, "needle", "test", &cancel, |p| {
        for dir in ["生成 目录", "test", "web/out", "node_modules"] {
            assert!(!p.starts_with(f.0.join(dir)));
        }
    })
    .unwrap();
    assert_eq!(text.hits.len(), 1);
    assert_eq!(text.hits[0].path, Path::new("src/Demo.rs"));
    let names = scan(&f.0, "Demo", Scope::Files(None), &cancel, |p| {
        assert!(!p.starts_with(f.0.join("生成 目录")) && !p.starts_with(f.0.join("web/out")));
    })
    .unwrap();
    assert_eq!(names.files.len(), 2);
    assert_eq!(
        search(&other.0, "needle", "", &cancel).unwrap().hits.len(),
        1
    );
    for invalid in ["[a-z", "a\nb", &"x".repeat(513)] {
        assert!(exclusions::save(&f.0, invalid).is_err());
        assert_eq!(exclusions::load(&f.0).unwrap(), rules);
    }
    exclusions::save(&f.0, "src").unwrap();
    assert_eq!(search(&f.0, "needle", "", &cancel).unwrap().hits.len(), 4);
    exclusions::save(&f.0, "").unwrap();
    assert!(exclusions::load(&f.0).unwrap().is_empty());
    assert_eq!(
        find_files(&f.0, "Demo", None, &cancel).unwrap().files.len(),
        5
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
fn definition_candidates_bound_files_not_lines_or_substrings() {
    let f = Fixture::new();
    let cancel = Cancel::default();
    let mut options = Options::default().mask("*.js").unwrap();
    options.case_sensitive = true;
    f.write("crowded.js", "audit();\r\n".repeat(ROWS + 5));
    f.write("last.js", "function audit() {}");
    f.write(
        "ignore.js",
        "Audit audit$ $audit _audit audit1 词audit audit名 audit\u{301}",
    );
    f.write("ignore.py", "audit");
    let (mut paths, truncated, skipped) =
        definitions::working_candidates(&f.0, "audit", &options, &cancel).unwrap();
    paths.sort();
    assert_eq!(
        paths,
        [PathBuf::from("crowded.js"), PathBuf::from("last.js")]
    );
    assert!(!truncated);
    assert_eq!(skipped, 0);

    // Text search still returns matching lines, with previews and its own cap.
    let text = search_with(&f.0, "audit", "", &options, &cancel).unwrap();
    assert!(text.truncated);
    assert_eq!(text.hits.len(), ROWS);
    assert!(!text.hits[0].context.is_empty());
    assert!(text.definition_paths.is_empty());
}

#[test]
fn definition_candidates_accept_literal_unicode_and_dollar_identifiers() {
    let f = Fixture::new();
    f.write("target.js", "\u{feff}$查找()\n计算(1); $();");
    f.write("other.js", "$查找2 名$查找 计算$ $计算 计算器 每次计算 $$");
    let mut options = Options::default();
    options.words = true;
    options.regex = true;
    for symbol in ["$查找", "计算", "$"] {
        let found = definitions::working_candidates(&f.0, symbol, &options, &Cancel::default());
        assert_eq!(found.unwrap(), (vec![PathBuf::from("target.js")], false, 0));
    }
}

#[test]
fn definition_candidates_preserve_file_limit_and_cancellation() {
    let f = Fixture::new();
    let cancel = Cancel::default();
    let mut options = Options::default();
    options.definitions = true;
    for index in 0..ROWS {
        f.write(&format!("{index}.js"), "audit()");
    }
    let find = || search_with(&f.0, "audit", "", &options, &cancel).unwrap();
    let exact = find();
    assert_eq!(exact.definition_paths.len(), ROWS);
    assert!(exact.hits.is_empty() && !exact.truncated);
    f.write("overflow.js", "audit()");
    let overflow = find();
    assert_eq!(overflow.definition_paths.len(), ROWS);
    assert!(overflow.truncated);
    assert!(
        scan_with(&f.0, "audit", &options, Scope::Text(""), &cancel, |path| {
            if path.is_file() {
                cancel.cancel();
            }
        })
        .is_err()
    );
}

#[test]
fn definition_explicit_types_respect_scope_without_searching_dependencies() {
    let f = Fixture::new();
    let path = Path::new("node_modules/@types/node/fs.d.ts");
    f.write(path.to_str().unwrap(), "declare function cpSync();");
    let allowed = || definitions::allows_explicit_type(&f.0, path).unwrap();
    assert!(allowed());
    let (paths, truncated, skipped) =
        definitions::working_candidates(&f.0, "cpSync", &Options::default(), &Cancel::default())
            .unwrap();
    assert!(paths.is_empty() && !truncated && skipped == 0);
    exclusions::save(&f.0, "*.d.ts").unwrap();
    assert!(!allowed());
}

#[test]
fn definition_candidates_report_unreadable_sources_only_in_scope() {
    let f = Fixture::new();
    let cancel = Cancel::default();
    let options = Options::default().mask("*.rs").unwrap();
    f.write("stub.rs", "fn audit() {}\n// audit");
    f.write(".gitignore", "hidden.rs\n");
    exclusions::save(&f.0, "generated").unwrap();
    for file in ["hidden.rs", "generated/a.rs", "node_modules/b.rs", "a.js"] {
        f.write(file, b"audit\0");
    }
    let find = || definitions::working_candidates(&f.0, "audit", &options, &cancel).unwrap();
    assert_eq!(find(), (vec![PathBuf::from("stub.rs")], false, 0));
    f.write("binary.rs", b"audit\0");
    f.write("invalid.rs", b"audit\xff");
    fs::File::create(f.0.join("large.rs"))
        .unwrap()
        .set_len(FILE_LIMIT as u64 + 1)
        .unwrap();
    assert_eq!(find(), (vec![PathBuf::from("stub.rs")], false, 3));
    let results = search_with(&f.0, "audit", "", &options, &cancel).unwrap();
    assert_eq!(results.skipped, 0);
    assert_eq!(results.hits.len(), 2);
    cancel.cancel();
    assert!(definitions::working_candidates(&f.0, "audit", &options, &cancel).is_err());
}

#[cfg(windows)]
#[test]
fn definition_candidates_recover_after_exclusive_lock_is_released() {
    use std::os::windows::fs::OpenOptionsExt;

    let f = Fixture::new();
    f.write("stub.rs", "fn audit() {}");
    f.write("hidden.rs", "fn audit() {}");
    let options = Options::default().mask("*.rs").unwrap();
    let find =
        || definitions::working_candidates(&f.0, "audit", &options, &Cancel::default()).unwrap();
    let lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(f.0.join("hidden.rs"))
        .unwrap();
    assert_eq!(find(), (vec![PathBuf::from("stub.rs")], false, 1));
    drop(lock);
    let (paths, truncated, skipped) = find();
    assert_eq!(paths.len(), 2);
    assert!(!truncated);
    assert_eq!(skipped, 0);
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

#[test]
fn file_names_share_pruning_and_never_search_body_text() {
    let f = Fixture::new();
    for path in [
        "src/QuickDemo.rs",
        "tests/QuickDemo.rs",
        "node_modules_extra/QuickDemo.rs",
        "lib/x/node_modules/QuickDemo.rs",
        "node_modules/QuickDemo.rs",
        "lib/ignored/QuickDemo.rs",
        ".git/QuickDemo.rs",
    ] {
        f.write(path, b"\0invalid utf8\xff");
    }
    f.write("lib/.gitignore", "ignored/\n");
    f.write("中文 目录/示例 文件.txt", "QuickDemo");
    let seen = RefCell::new(vec![]);
    let result = scan(
        &f.0,
        "quickDemo",
        Scope::Files(None),
        &Cancel::default(),
        |p| seen.borrow_mut().push(p.to_owned()),
    )
    .unwrap();
    assert_eq!(result.files.len(), 3);
    assert!(result.hits.is_empty());
    assert!(
        seen.borrow()
            .iter()
            .all(|p| !p.components().any(|c| matches!(
                c.as_os_str().to_str(),
                Some("node_modules" | ".git" | "ignored")
            )))
    );
    let result = find_files(&f.0, r"sr\QD.rs:3", None, &Cancel::default()).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, Path::new("src/QuickDemo.rs"));
    assert_eq!(result.line, Some(2));
    assert_eq!(result.files[0].highlights, [0..1, 5..6, 9..12]);
    assert_eq!(result.files[0].parent_highlights.len(), 1);
    assert_eq!(result.files[0].parent_highlights[0], 0..2);
    let result = find_files(&f.0, "中文/示例 文件:1", None, &Cancel::default()).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].highlights[0], 0.."示例 文件".len());
    assert_eq!(result.files[0].parent_highlights[0], 0.."中文".len());
    assert_eq!(result.line, Some(0));
    for q in ["", "  ", ":42", "QuickDemo:x"] {
        assert!(
            find_files(&f.0, q, None, &Cancel::default())
                .unwrap()
                .files
                .is_empty()
        );
    }
    let token = Cancel::default();
    assert!(scan(&f.0, "Q", Scope::Files(None), &token, |_| token.cancel()).is_err());
    assert!(find_files(&f.0, &"a".repeat(513), None, &Cancel::default()).is_err());
}

#[test]
fn file_name_limit_retains_late_exact_and_prefix_matches() {
    let mut names = names::Matcher::new("demo").unwrap();
    for n in 0..NAME_LIMIT + 1 {
        names.consider(Path::new(&format!("a/{n}-Demo.txt")));
    }
    names.consider(Path::new("b/demo.rs"));
    names.consider(Path::new("c/demo"));
    let found = names.finish(0);
    assert!(found.truncated);
    assert_eq!(found.files.len(), NAME_LIMIT);
    assert_eq!(found.files[0].path, Path::new("c/demo"));
    assert_eq!(found.files[1].path, Path::new("b/demo.rs"));
}

fn ordered(query: &str, paths: &[&str]) -> Vec<String> {
    let Some(mut names) = names::Matcher::new(query) else {
        return vec![];
    };
    names.project = "plico-quick-cases-a1b1".into();
    for path in paths.iter().rev() {
        names.consider(Path::new(path));
    }
    names
        .finish(0)
        .files
        .into_iter()
        .map(|f| f.path.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn goto_file_directory_groups_and_name_order() {
    let paths = [
        "src/QuickDemo.rs",
        "module/src/QuickDemo.rs",
        "src/Quick3Demo.rs",
        "src/QuickDemoTest.rs",
        "src/quick-demo.rs",
        "src/MyQuickDemo.rs",
        "SourceRoot/pkg-a/QuickDemo.rs",
    ];
    for query in ["sr/QD.rs", r"sr\QD.rs"] {
        assert_eq!(ordered(query, &paths), paths);
    }
    assert_eq!(
        ordered("srcQD", &paths),
        [paths[0], paths[1], paths[3], paths[5], paths[2], paths[4]]
    );
    assert_eq!(ordered("SR/QuDe", &paths)[0], paths[6]);
    let mut names = names::Matcher::new("SR/QuDe").unwrap();
    names.consider(Path::new(paths[6]));
    assert_eq!(names.finish(0).files[0].parent_highlights, [0..1, 6..7]);
    assert_eq!(ordered("so/p/QuDe", &paths), [paths[6]]);
    for query in ["src//QuickDemo.rs", "qkdm", "sr QD"] {
        assert!(ordered(query, &paths).is_empty(), "{query}");
    }
    let variants = ["src/quickDemos.ts", "src/QuickDemo.rs", "src/quick-demo.rs"];
    assert_eq!(ordered("qd", &variants), variants);
    assert_eq!(ordered("QD", &variants)[0], variants[1]);
    // GotoFileCellRenderer includes the content root as a directory.
    assert_eq!(ordered("QD", &["lib/a.b/a-b.c.d"]), ["lib/a.b/a-b.c.d"]);
    let paths = ["foo/index.html", "bar/foo/index.html", "foo/bar/index.html"];
    assert_eq!(ordered("./foo/in", &paths), paths);
    assert_eq!(ordered("fbindex", &paths), [paths[2]]);
    assert_eq!(
        ordered("foo/goo/file", &["foo/bar/goo/file.txt"]),
        ["foo/bar/goo/file.txt"]
    );
}

#[test]
fn goto_file_word_boundaries_and_punctuation() {
    let paths = [
        "foo-bar.component.ts",
        "foo_bar.component.ts",
        "ooFooBar.ts",
        "foobar.ts",
    ];
    assert_eq!(ordered("fb", &paths), paths[..3]);
    assert_eq!(ordered("foo b", &paths), paths[..3]);
    assert_eq!(ordered("fbc", &paths), paths[..2]);
    assert_eq!(ordered("foo-bar.c.ts", &paths), paths[..1]);
    assert!(ordered("foo.bar", &paths).is_empty());
    let paths = ["示例 文件.txt", "示例文件.md"];
    assert_eq!(ordered("示例 文件", &paths), paths);
    assert_eq!(ordered("示文", &paths), [paths[1], paths[0]]);
    // ChooseByNameTest and NameUtilMatchingTest
    assert_eq!(
        ordered("SA", &["sache.txt", "ServiceAccessor.java"])[0],
        "ServiceAccessor.java"
    );
    for (query, name, expected) in [
        ("HP3T", "HTMLParser3Test.java", true),
        ("BLWN", "base-layout-without-navigation.xhtml", true),
        ("ja.js", "jquery.autocomplete.js", false),
        ("j.js", "jquery.autocomplete.js", true),
        ("012", "001122", false),
        ("012", "0a1_22", true),
        ("*.rs", "QuickDemo.rs", true),
    ] {
        assert_eq!(
            !ordered(query, &[name]).is_empty(),
            expected,
            "{query} in {name}"
        );
    }
}

#[test]
fn file_location_and_active_document_proximity() {
    let f = Fixture::new();
    for path in ["src/Demo.rs", "tests/Demo.rs", "tests/Demo.md"] {
        f.write(path, "demo");
    }
    for (suffix, line) in [
        (":", None),
        (":0", None),
        (":999999999999999999999", None),
        (":0003", Some(2)),
        (": 2", Some(1)),
        (":2:1", Some(1)),
    ] {
        let found = find_files(
            &f.0,
            &format!("Demo{suffix}"),
            Some(Path::new("tests/Demo.rs")),
            &Cancel::default(),
        )
        .unwrap();
        assert_eq!(found.line, line);
        assert_eq!(found.files[0].path, Path::new("tests/Demo.rs"));
        assert_eq!(found.files[1].path, Path::new("tests/Demo.md"));
        assert_eq!(found.files[2].path, Path::new("src/Demo.rs"));
    }
    for query in ["Demo.rs:x", "Demo.rs:2x"] {
        assert!(
            find_files(&f.0, query, None, &Cancel::default())
                .unwrap()
                .files
                .is_empty()
        );
    }
}
