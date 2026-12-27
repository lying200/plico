use super::*;
use std::fs;

fn working(dir: &str, body: &str, needle: &str) -> Request {
    let mut req = query("src/app.ts", body, needle);
    req.scope = Scope::Working;
    req.root = std::env::temp_dir().join(format!("plico-nav-{dir}-{}", std::process::id()));
    fs::create_dir_all(req.root.join("src")).unwrap();
    req
}

#[test]
fn explicit_import_follows_exports_not_workspace_homonyms() {
    let mut req = working(
        "named",
        "import {\n run as start,\n} from '../api.js';\nstart()",
        "start()",
    );
    let root = req.root.clone();
    let token = Cancel::default();
    fs::write(root.join("other.ts"), "export function run() {}").unwrap();
    fs::write(
        root.join("api.ts"),
        "export { original as run } from './bridge'",
    )
    .unwrap();
    fs::write(
        root.join("bridge.ts"),
        "export { original } from './target'",
    )
    .unwrap();
    fs::write(root.join("target.ts"), "// disk").unwrap();
    Arc::make_mut(&mut req.drafts).insert(
        "target.ts".into(),
        Rope::from_str("\nexport function original() {}"),
    );
    let hit = resolve(req, &token).unwrap();
    assert!(!hit.choose && !hit.incomplete);
    assert_eq!(hit.targets[0].path, Path::new("target.ts"));
    assert_eq!(hit.targets[0].line, 1);

    let lookup = || {
        resolve(
            working("named", "import { run } from '../api.js'; run()", "run()"),
            &token,
        )
    };
    fs::write(
        root.join("target.ts"),
        "export { run as original } from './api.js'",
    )
    .unwrap();
    assert_eq!(lookup().err(), Some(LIMITED));
    fs::write(root.join("api.ts"), "function run(){}").unwrap();
    assert_eq!(lookup().err(), Some(NONE));
    fs::write(root.join("api.ts"), "export function run() {}").unwrap();
    fs::write(root.join("api.js"), "export function run() {}").unwrap();
    let both = lookup().unwrap();
    assert!(both.choose);
    assert_eq!(both.targets.len(), 2);
    fs::write(root.join(".gitignore"), "/api.js\n").unwrap();
    let one = lookup().unwrap();
    assert!(one.choose && one.incomplete);
    assert_eq!(one.targets.len(), 1);
    assert_eq!(one.targets[0].path, Path::new("api.ts"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn local_scope_beats_import_even_after_the_call() {
    let token = Cancel::default();
    for body in [
        "import { save } from 'remote';\nfunction a(){ save();\nfunction save(){} }",
        "import { save } from 'remote';\nfunction a(){\nconst save = () => {}; save(); }",
        "import { saveAs } from './remote';\nsave();\nfunction save(){}",
    ] {
        let hit = resolve(query("a.ts", body, "save();"), &token).unwrap();
        assert!(!hit.choose && !hit.usages);
        assert_eq!(hit.targets[0].line, 2);
    }
    for tail in [
        "function a(save){save()}",
        "list.map(save => save())",
        "function a({ save }) { save() }",
        "function a([ { fn: save } ]) { save() }",
        "const { save } = require('other'); save()",
        "for (let {save} of actions) { save() }",
    ] {
        let body = format!("import {{ save }} from './file';\n{tail}");
        assert_eq!(
            resolve(query("a.js", &body, "save()"), &token).err(),
            Some(NONE)
        );
    }
}

#[test]
fn node_builtin_never_uses_a_mock_or_a_different_revision() {
    let token = Cancel::default();
    let body = "import { cpSync } from 'node:fs';\ncpSync(a,b); cpSync(c,d);";
    let request = || working("builtin", body, "cpSync(");
    let root = request().root;
    fs::write(root.join("src/fs.ts"), "export function cpSync(){}").unwrap();
    assert_eq!(resolve(request(), &token).err(), Some(javascript::BUILTIN));
    let calls = resolve(working("builtin", body, "cpSync }"), &token).unwrap();
    assert!(calls.usages && calls.choose && !calls.open_files);
    assert_eq!(calls.targets.len(), 2);
    assert_eq!(calls.targets[0].line, 1);
    assert_eq!(calls.targets[1].column, 13);
    let aliased = "import { cpSync as copy } from 'fs';\nfunction cpSync(){}\ncopy();\nfunction f({copy}) { copy() }\nfunction g({copy: other}) { copy() }";
    let alias_request = || working("builtin", aliased, "cpSync as");
    let calls = resolve(alias_request(), &token).unwrap();
    assert!(calls.usages && calls.choose);
    assert_eq!(
        calls.targets.iter().map(|t| t.line).collect::<Vec<_>>(),
        vec![2, 4]
    );
    let path = Path::new("node_modules/@types/node/fs.d.ts");
    fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
    fs::write(
        root.join(path),
        "declare module \"node:fs\" {\n function cpSync(source: string): void;\n}",
    )
    .unwrap();
    let hit = resolve(request(), &token).unwrap();
    assert!(!hit.choose);
    assert_eq!(hit.targets[0].path, path);
    assert_eq!(hit.targets[0].line, 1);
    let bare = resolve(alias_request(), &token).unwrap();
    assert!(!bare.choose && !bare.usages);
    assert_eq!(bare.targets, hit.targets);
    for scope in [Scope::Buffer, Scope::Revision("a".repeat(40))] {
        let mut req = request();
        req.scope = scope;
        assert_eq!(resolve(req, &token).err(), Some(javascript::BUILTIN));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inactive_tabs_use_current_text_and_never_expand_to_closed_or_ignored_files() {
    let token = Cancel::default();
    let req = || working("tabs", "export function render() {}", "render()");
    let root = req().root;
    let caller = PathBuf::from("src/app.test.ts");
    let ignored = PathBuf::from("src/ignored.ts");
    let body = "import { render } from './app';\nit('render', () => { render(); });";
    for path in [&caller, &ignored, &PathBuf::from("src/closed.ts")] {
        fs::write(root.join(path), body).unwrap();
    }
    fs::write(root.join(".gitignore"), "ignored.ts\n").unwrap();
    let paths = [ignored, caller.clone(), caller.clone()];
    let lookup = |open: &Drafts| resolve_open(req(), &token, open, &paths);
    let result = lookup(&Drafts::default()).unwrap();
    assert!(result.choose && result.usages && !result.incomplete);
    assert_eq!(result.targets.len(), 1);
    assert_eq!(result.targets[0].path, caller);
    assert_eq!(result.targets[0].line, 1);
    let open = Arc::new(HashMap::from([(
        caller.clone(),
        Rope::from_str("// removed"),
    )]));
    assert_eq!(lookup(&open).err(), Some(usages::EMPTY_OPEN));
    fs::write(root.join(&caller), format!("\n{body}")).unwrap();
    assert_eq!(lookup(&Drafts::default()).unwrap().targets[0].line, 2);
    let mut revision = req();
    revision.scope = Scope::Revision("a".repeat(40));
    assert_eq!(
        resolve_open(revision, &token, &Drafts::default(), &paths).err(),
        Some(usages::EMPTY)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reverse_calls_need_the_same_binding_and_keep_columns() {
    let token = Cancel::default();
    let req = working(
        "calls",
        "export function read(){}\nread(); read();\nfunction other(){ function read(){} read() }",
        "read()",
    );
    let root = req.root.clone();
    let mut open = Drafts::default();
    for (path, text) in [
        (
            "src/client.ts",
            "import { read as parse } from './app.js';\nparse();\nfunction other(parse){parse()}\nconst nested = parse => parse()",
        ),
        ("src/other.ts", "import { read } from './other-lib'; read()"),
        ("src/third.ts", "const obj = { read(){} }; obj.read()"),
        ("src/unrelated.ts", "read()"),
    ] {
        Arc::make_mut(&mut open).insert(path.into(), Rope::from_str(text));
    }
    let result = resolve_open(req, &token, &open, &[]).unwrap();
    assert!(result.usages && result.choose && result.open_files && !result.incomplete);
    let positions: Vec<_> = result
        .targets
        .iter()
        .map(|t| (t.path.as_path(), t.line, t.column))
        .collect();
    assert_eq!(
        positions,
        vec![
            (Path::new("src/app.ts"), 1, 0),
            (Path::new("src/app.ts"), 1, 8),
            (Path::new("src/client.ts"), 1, 0)
        ]
    );
    fs::remove_dir_all(root).unwrap();
}
