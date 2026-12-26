use super::*;
fn query(file: &str, text: &str, needle: &str) -> Request {
    Request {
        root: PathBuf::new(),
        path: file.into(),
        scope: Scope::Buffer,
        text: text.into(),
        offset: text.find(needle).unwrap() + 1,
        drafts: Default::default(),
    }
}

#[test]
fn functions_and_types_in_supported_grammars() {
    for (file, text) in [
        ("x.rs", "fn run(){ helper(); }\nfn helper() {}"),
        ("x.py", "helper()\ndef helper(): pass"),
        ("x.kt", "fun run() { helper() }\nfun helper() = 1"),
        (
            "x.java",
            "class A { void run(){ helper(); }\nvoid helper() {} }",
        ),
        ("x.ts", "helper();\nconst helper = () => 42;"),
        ("x.js", "helper();\nfunction helper() {}"),
        (
            "x.cpp",
            "void run(){ helper(); }\nint helper() { return 1; }",
        ),
        (
            "x.go",
            "package a; func run(){ helper() } \nfunc helper() {}",
        ),
        (
            "x.cs",
            "class A { void Run(){ helper(); }\nint helper(){return 2;} }",
        ),
        ("x.rs", "fn use_it(x: helper) {}\nstruct helper;"),
    ] {
        let result = resolve(query(file, text, "helper"), &Cancel::default())
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(result.targets.len(), 1, "{file}");
        assert_eq!(result.targets[0].line, 1, "{file}");
        assert!(!result.choose);
    }
}

#[test]
fn strings_comments_and_calls_are_not_declarations() {
    let text = "fn run(){ helper(); }\n// fn helper() {}\nconst S:&str=\"fn helper() {}\";";
    for offset in text.match_indices("helper").map(|(i, _)| i + 1) {
        let mut request = query("x.rs", text, "helper");
        request.offset = offset;
        assert_eq!(resolve(request, &Cancel::default()).err(), Some(NONE));
    }
    let text = "// helper()\nfn helper() {}";
    assert_eq!(
        resolve(query("x.rs", text, "helper"), &Cancel::default()).err(),
        Some(NONE)
    );
}

#[test]
fn overloads_and_dynamic_methods_require_choice() {
    let external = "fn run() { outside::helper(); }\nfn helper() {}";
    assert!(
        resolve(query("x.rs", external, "helper"), &Cancel::default())
            .unwrap()
            .choose
    );
    let text = "fn main(){ obj.helper(); }\nimpl A { fn helper(&self) {} }\nimpl B { fn helper(&self) {} }";
    for source in [
        text,
        text.lines().take(2).collect::<Vec<_>>().join("\n").as_str(),
    ] {
        let result = resolve(query("x.rs", source, "helper"), &Cancel::default()).unwrap();
        assert!(result.choose);
        assert_eq!(result.targets.len(), source.lines().count() - 1);
    }
}

#[test]
fn cross_file_search_obeys_ignores_and_open_documents() {
    let root = std::env::temp_dir().join(format!("plico-def-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("node_modules")).unwrap();
    for file in ["node_modules/f.rs", "hidden.rs", "tools.rs", "other.rs"] {
        std::fs::write(root.join(file), "pub fn helper() {}").unwrap();
    }
    std::fs::write(root.join(".gitignore"), "hidden.rs\n").unwrap();
    let mut req = query(
        "main.rs",
        "use tools::helper;\nfn main(){helper()}",
        "helper()",
    );
    req.root = root.clone();
    req.scope = Scope::Working;
    std::fs::write(root.join("tools.rs"), "// no declaration on disk").unwrap();
    for file in ["tools.rs", "node_modules/f.rs", "hidden.rs"] {
        Arc::make_mut(&mut req.drafts)
            .insert(file.into(), Rope::from_str("\n\npub fn helper() {}"));
    }
    let result = resolve(req, &Cancel::default()).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(result.choose);
    assert_eq!(result.targets.len(), 2);
    assert_eq!(result.targets[0].path, Path::new("tools.rs"));
    assert_eq!(result.targets[0].line, 2);
}

#[test]
fn cancelled_lookup_and_editor_character_position() {
    let req = query(
        "x.rs",
        "fn f(){ helper(); }\n/* 🐈 */ fn helper() {}",
        "helper",
    );
    let token = Cancel::default();
    let result = resolve(req, &token).unwrap();
    assert_eq!(
        result.targets[0].column,
        "/* 🐈 */ fn ".chars().count() as u32
    );
    token.cancel();
    assert!(
        resolve(
            query("x.rs", "fn f(){ helper(); }\nfn helper() {}", "helper"),
            &token
        )
        .is_err()
    );
}

#[test]
fn incomplete_edits_unicode_and_identifier_edges() {
    let text = "fn main() { 计算(2); }\r\n/* 🧭 */ fn 计算(n: i32) {}\r\nfn pending(";
    let start = text.find("计算").unwrap();
    for offset in [start, start + 3, start + 6] {
        let mut req = query("main.rs", text, "计算");
        req.offset = offset;
        let result = resolve(req, &Cancel::default()).unwrap();
        assert_eq!(result.targets[0].line, 1);
        assert_eq!(
            result.targets[0].column,
            "/* 🧭 */ fn ".chars().count() as u32
        );
    }
    for offset in [start + 1, text.len() + 1, start + 7] {
        let mut req = query("main.rs", text, "计算");
        req.offset = offset;
        assert_eq!(resolve(req, &Cancel::default()).err(), Some(NONE));
    }
    // An unclosed item may be represented only by an ERROR subtree.
    // A name in that subtree is not sufficient proof of a declaration.
    let mut req = query("main.rs", text, "计算");
    req.text = text.split("{}").next().unwrap().to_owned() + "{";
    req.offset = start;
    assert_eq!(resolve(req, &Cancel::default()).err(), Some(NONE));
}

#[test]
fn shadowed_calls_do_not_auto_jump_to_unrelated_functions() {
    for (file, text) in [
        (
            "main.rs",
            "fn run(helper: fn()) { helper(); }\nfn helper() {}",
        ),
        (
            "main.rs",
            "fn run(){ let helper = || {}; helper(); }\nfn helper() {}",
        ),
        ("a.py", "def run(helper):\n    helper()\ndef helper(): pass"),
        (
            "a.ts",
            "function run(helper: () => void) { helper(); }\nfunction helper() {}",
        ),
        (
            "a.js",
            "function run() { helper(); }\nfunction other() { function helper() {} }",
        ),
        (
            "a.rs",
            "fn run(){ helper(); }\nimpl A { fn helper(&self) {} }",
        ),
    ] {
        let result = resolve(query(file, text, "helper()"), &Cancel::default());
        assert!(result.is_err() || result.unwrap().choose, "{file}: {text}");
    }
}

#[test]
fn edited_javascript_function_properties_are_not_plain_values() {
    for decl in [
        "const obj = { helper: () => 1 };",
        "obj.helper = function() {};",
        "obj.helper = () => 1;",
        "class A { helper = () => 1; }",
    ] {
        let text = format!("obj.helper();\n{decl}\nconst other = {{ helper: 123 }};");
        let result = resolve(query("app.js", &text, "helper"), &Cancel::default())
            .unwrap_or_else(|e| panic!("{decl}: {e}"));
        assert!(result.choose);
        assert_eq!(result.targets.len(), 1);
        assert_eq!(result.targets[0].line, 1);
    }
}

#[test]
fn working_edits_supersede_disk_until_undo() {
    let root = std::env::temp_dir().join(format!("plico-draft-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = Path::new("工具.rs");
    std::fs::write(root.join(path), "fn helper() {}").unwrap();
    let resolve_draft = |name: &str, text: &str| {
        let mut req = query("main.rs", &format!("fn main() {{ {name}(); }}"), name);
        req.scope = Scope::Working;
        req.root = root.clone();
        Arc::make_mut(&mut req.drafts).insert(path.to_owned(), Rope::from_str(text));
        resolve(req, &Cancel::default())
    };
    for edit in [
        "",
        "fn renamed() {}",
        "// fn helper() {}",
        "fn helper_more() {}",
    ] {
        assert_eq!(resolve_draft("helper", edit).err(), Some(NONE));
    }
    for (name, text, line) in [
        ("renamed", "\n\nfn renamed() {}", 2),
        ("helper", "\nfn helper() {}", 1),
        ("helper", "fn helper() {}", 0),
    ] {
        let matches = resolve_draft(name, text).unwrap();
        assert_eq!(matches.targets[0].line, line);
        assert_eq!(matches.targets[0].path, path);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unrelated_scopes_do_not_block_legitimate_local_calls() {
    for (file, text) in [
        (
            "main.rs",
            "fn other(helper: fn()) {}\nfn run(){ helper(); }\nfn helper() {}",
        ),
        (
            "main.py",
            "def other(helper): pass\nhelper()\ndef helper(): pass",
        ),
        (
            "app.ts",
            "function other(helper: string) {}\nhelper();\nconst helper = () => 1;",
        ),
        (
            "a.kt",
            "fun other(helper: Int) {}\nfun run() { helper() }\nfun helper() = 1",
        ),
    ] {
        let result = resolve(query(file, text, "helper()"), &Cancel::default()).unwrap();
        assert_eq!(result.targets[0].line, 2, "{file}");
        assert!(!result.choose, "{file}");
    }
}

#[test]
fn partial_search_must_not_auto_jump_even_if_only_one_target_was_read() {
    let root = std::env::temp_dir().join(format!("plico-truncated-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut req = query("main.rs", "fn run() { helper(); }", "helper");
    req.root = root.clone();
    req.scope = Scope::Working;
    for i in 0..=MAX_FILES {
        let text = if i == 0 || i == MAX_FILES {
            "fn helper() {}"
        } else {
            "// helper()"
        };
        std::fs::write(root.join(format!("part{i:03}.rs")), text).unwrap();
    }
    let matches = resolve(req, &Cancel::default()).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(matches.targets.len(), 1);
    assert!(matches.incomplete && matches.choose);
}

#[test]
fn draft_budget_does_not_block_a_local_definition() {
    let mut req = query("main.rs", "fn run(){ helper() }\nfn helper() {}", "helper");
    req.scope = Scope::Working;
    let draft = Rope::from_str(&"x".repeat(1024 * 1024));
    for i in 0..13 {
        Arc::make_mut(&mut req.drafts).insert(format!("file{i}.rs").into(), draft.clone());
    }
    let matches = resolve(req, &Cancel::default()).unwrap();
    assert_eq!(matches.targets[0].line, 1);
    assert!(!matches.choose);
}
