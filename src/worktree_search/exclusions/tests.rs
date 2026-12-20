use super::*;

#[test]
fn file_patterns_respect_direct_recursive_and_middle_wildcards() {
    #[cfg(windows)]
    assert!(Pattern::parse(Path::new(r"C:\Work"), "file[work]:src//*").is_ok());
    let root = Path::new("工作 区");
    let direct = Pattern::parse(root, "file[工作 区]:src/*").unwrap();
    let recursive = Pattern::parse(root, "file:src//*").unwrap();
    let css = Pattern::parse(root, "file:src/*.css").unwrap();
    for pattern in [&direct, &recursive, &css] {
        assert!(pattern.matches(Path::new("src/a.css")));
        assert!(!pattern.matches(Path::new("other/a.css")));
        assert!(!pattern.may_include_dir(Path::new("other")));
    }
    let nested = Path::new("src/中文 子目录/a.css");
    assert!(!direct.matches(nested));
    assert!(recursive.matches(nested));
    assert!(css.matches(nested));
    assert!(!direct.includes_dir(Path::new("src")));
    assert!(!direct.may_include_dir(nested.parent().unwrap()));
    assert!(recursive.includes_dir(Path::new("src")));
    assert!(!Pattern::parse(root, "").unwrap().matches(nested));
    for bad in [
        "!",
        "file:",
        "file:src//* && !file:src/tmp//*",
        "file:../foo",
        "file:[bad||",
        "file[else]:src/*",
        "(file:ok",
    ] {
        assert!(Pattern::parse(root, bad).is_err(), "{bad}");
    }
}

#[test]
fn editor_actions_follow_scope_editor_panel_precedence_and_cancellation() {
    let root = Path::new("demo");
    for (recursive, glob) in [(false, "*"), (true, "*/")] {
        let added = edit(root, "", Path::new(""), true, true, recursive).unwrap();
        assert_eq!(added, format!("file[demo]:{glob}"));
        let matcher = Pattern::parse(root, &added).unwrap();
        assert!(matcher.matches(Path::new("root.txt")));
        assert_eq!(matcher.matches(Path::new("src/file.txt")), recursive);
    }
    let add = |current: &str, name: &str, include: bool| {
        edit(
            Path::new("demo"),
            current,
            Path::new(name),
            false,
            include,
            false,
        )
        .unwrap()
    };
    let a = add("", "A", true);
    assert_eq!(add(&a, "A", false), "");
    assert_eq!(add("!file:A&&!file:A", "A", true), "");
    assert_eq!(add("file:A||file:B", "A", false), "file:B");
    let b = add(&a, "B", true);
    let c = add(&b, "C", false);
    let d = add(&c, "D", true);
    assert_eq!(
        add(&d, "E", false),
        "((file:A||file:B)&&!file:C||file:D)&&!file:E"
    );
    let dir = edit(Path::new("demo"), "", Path::new("lib"), true, false, true).unwrap();
    assert_eq!(
        add(&dir, "generated/Demo.txt", false),
        "!file[demo]:lib//*&&!file:generated/Demo.txt"
    );
}

fn fixture(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("plico-{}-{}", label, std::process::id()));
    fs::create_dir(&root).unwrap();
    root
}

#[test]
fn persists_independent_selections_and_protects_invalid_settings() {
    let root = fixture("scope-store");
    let legacy = "生成 目录, *.map, libs/(vendor), A&&B, C%29";
    save(&root, legacy).unwrap();
    assert_eq!(load(&root).unwrap(), legacy);
    let migrated = Scopes::active(&root, false).unwrap().unwrap();
    for name in [
        "生成 目录/demo",
        "a/b.map",
        "libs/(vendor)/test",
        "A&&B/a",
        "C%29/foo",
    ] {
        assert!(!migrated.matches(Path::new(name)), "{name}");
    }
    let mut scopes = Scopes::load(&root).unwrap();
    assert_eq!(scopes.text, scopes.files);
    assert!(scopes.files.is_some());
    scopes.rename(0, "本地".into());
    scopes.items.push(NamedScope {
        name: "Src".into(),
        pattern: "file:src//*".into(),
    });
    scopes.select(true, Some("Src".into()));
    scopes.save(&root).unwrap();
    assert_eq!(Scopes::load(&root).unwrap(), scopes);
    assert_eq!(scopes.selected(false), Some("本地"));
    assert_eq!(scopes.selected(true), Some("Src"));
    let mut bad = scopes.clone();
    bad.rename(1, "本地".into());
    assert!(bad.save(&root).is_err());
    assert_eq!(Scopes::load(&root).unwrap(), scopes);
    scopes.remove(0);
    assert_eq!(scopes.text, None);
    assert!(scopes.files.is_some());
    let path = file(&root).unwrap();
    fs::write(&path, "\0scopes-1\nbroken").unwrap();
    assert!(scopes.save(&root).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "\0scopes-1\nbroken");
    fs::remove_file(path).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn scope_tree_and_scans_prune_before_opening_and_respect_overrides() {
    let root = fixture("scope-tree");
    for folder in [
        "generated",
        "src",
        "src/tmp",
        "src/tmp/keep",
        "src/node_modules",
        ".git",
        "忽略 目录",
    ] {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("Demo.txt"), "needle").unwrap();
    }
    fs::write(root.join(".gitignore"), "忽略 目录/").unwrap();
    let cancel = Cancel::default();
    let entries = children(&root, Path::new(""), &cancel).unwrap();
    assert_eq!(entries.iter().filter(|e| e.dir).count(), 2);
    assert_eq!(children(&root, Path::new("src"), &cancel).unwrap().len(), 2);
    for bad in ["../src", "src/node_modules", ".git", "忽略 目录"] {
        assert!(children(&root, Path::new(bad), &cancel).is_err());
    }
    let scopes = Scopes {
        items: vec![NamedScope {
            name: "src".into(),
            pattern: "file:src//*&&!file:src/tmp//*||file:src/tmp/keep//*".into(),
        }],
        text: Some("src".into()),
        files: None,
    };
    scopes.save(&root).unwrap();
    let pattern = Pattern::parse(&root, "file:src//*").unwrap();
    // The count includes ignored-by-scope paths but never Git metadata or ignored files.
    assert_eq!(count(&root, &pattern, &cancel).unwrap(), (3, 5, false));
    let empty = Pattern::parse(&root, "").unwrap();
    assert_eq!(count(&root, &empty, &cancel).unwrap(), (0, 5, false));
    let result = run(&root, "needle", "", &cancel, |p| {
        assert!(!p.starts_with(root.join("generated")));
        assert_ne!(p, root.join("src/tmp/Demo.txt"));
    })
    .unwrap();
    assert_eq!(result.hits.len(), 2);
    assert_eq!(
        find_files(&root, "Demo.txt", None, &cancel)
            .unwrap()
            .files
            .len(),
        4
    );
    cancel.cancel();
    assert!(count(&root, &pattern, &cancel).is_err());
    assert!(children(&root, Path::new(""), &cancel).is_err());
    fs::remove_file(file(&root).unwrap()).unwrap();
    fs::remove_dir_all(root).unwrap();
}
