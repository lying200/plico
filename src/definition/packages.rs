//! Explicit imports only. A same-name method in an unrelated package cannot
//! resolve a package-qualified Go call or a single static Java import.
use super::*;

type Lookup = Result<Matches, &'static str>;

pub(super) fn resolve(q: &Request, node: Node<'_>, word: &str, cancel: &Cancel) -> Option<Lookup> {
    let root = std::iter::successors(Some(node), |n| n.parent()).last()?;
    let parent = node.parent()?;
    match parent.kind() {
        "selector_expression" if parent.child_by_field_name("field") == Some(node) => {
            let recv = parent.child_by_field_name("operand")?;
            if recv.kind() != "identifier" || !word.starts_with(char::is_uppercase) {
                return None;
            }
            let name = &q.text[recv.byte_range()];
            let (import, aliased) = go_import(root, &q.text, name)?;
            if root.has_error() || shadowed_package(recv, &q.text, name) {
                return Some(Err(NONE));
            }
            Some(go(q, import, (!aliased).then_some(name), word, cancel))
        }
        "method_invocation"
            if parent.child_by_field_name("object").is_none()
                && parent.child_by_field_name("name") == Some(node) =>
        {
            let mut cursor = root.walk();
            let mut owners = root.named_children(&mut cursor).filter_map(|import| {
                if import.kind() != "import_declaration"
                    || import.has_error()
                    || !token(import, "static")
                    || token(import, "asterisk")
                {
                    return None;
                }
                let path = import
                    .named_children(&mut import.walk())
                    .find(|n| n.kind() == "scoped_identifier")?;
                let (owner, method) = q.text[path.byte_range()].rsplit_once('.')?;
                (word == method).then_some(owner)
            });
            let owner = owners.next()?;
            // Multiple static imports or local methods require overload resolution.
            let mut inherited = false;
            for n in std::iter::successors(Some(parent), |n| n.parent()) {
                if matches!(n.kind(), "class_body" | "interface_body" | "enum_body")
                    && n.named_children(&mut n.walk())
                        .any(|m| m.kind() == "method_declaration" && named(m, &q.text, word))
                {
                    return None;
                }
                inherited |= n.child_by_field_name("superclass").is_some()
                    || n.child_by_field_name("interfaces").is_some();
            }
            if owners.next().is_some() {
                return None;
            }
            Some(java(q, root, owner, word, inherited, cancel))
        }
        _ => None,
    }
}

fn named(node: Node<'_>, text: &str, name: &str) -> bool {
    node.child_by_field_name("name")
        .is_some_and(|n| &text[n.byte_range()] == name)
}

fn token(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|c| c.kind() == kind)
}

fn java_package<'t>(root: Node<'_>, text: &'t str) -> Option<&'t str> {
    let package = root
        .named_children(&mut root.walk())
        .find(|n| n.kind() == "package_declaration")?;
    let name = package
        .named_children(&mut package.walk())
        .find(|n| matches!(n.kind(), "scoped_identifier" | "identifier"))?;
    text.get(name.byte_range())
}

fn java(
    q: &Request,
    root: Node<'_>,
    owner: &str,
    word: &str,
    inherited: bool,
    cancel: &Cancel,
) -> Lookup {
    let (package, class) = owner.rsplit_once('.').ok_or(NONE)?;
    let source = java_package(root, &q.text).unwrap_or("");
    let mut dir = q.path.parent().ok_or(NONE)?;
    for part in source.split('.').rev().filter(|p| !p.is_empty()) {
        if dir.file_name().is_none_or(|n| n != part) {
            return Err(NONE);
        }
        dir = dir.parent().ok_or(NONE)?;
    }
    let mut path = dir.to_path_buf();
    for part in owner.split('.') {
        if part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            return Err(NONE);
        }
        path.push(part)
    }
    path.set_extension("java");
    let project = Project::new(&q.root).map_err(|_| FAILED)?;
    let text = read_candidate(q, &project, &path, cancel)?.ok_or(NONE)?;
    let tree = parse("java", &text).ok_or(FAILED)?;
    let unit = tree.root_node();
    if java_package(unit, &text) != Some(package) {
        return Err(NONE);
    }
    let ty = unit
        .named_children(&mut unit.walk())
        .find(|n| named(*n, &text, class))
        .ok_or(NONE)?;
    let body = ty.child_by_field_name("body").ok_or(NONE)?;
    let mut targets = vec![];
    for method in body.named_children(&mut body.walk()) {
        if cancel.cancelled() {
            return Err(NONE);
        }
        if method.kind() != "method_declaration" || !named(method, &text, word) {
            continue;
        }
        let Some(mods) = method
            .named_children(&mut method.walk())
            .find(|n| n.kind() == "modifiers")
        else {
            continue;
        };
        if !token(mods, "static")
            || token(mods, "private")
            || (package != source && !token(mods, "public") && ty.kind() != "interface_declaration")
        {
            continue;
        }
        let name = method.child_by_field_name("name").ok_or(NONE)?;
        targets.push(target(&path, &text, method, name, false));
        if targets.len() == MAX_TARGETS {
            break;
        }
    }
    let incomplete = root.has_error() || unit.has_error() || targets.len() == MAX_TARGETS;
    resolved(
        targets,
        incomplete,
        inherited || ty.child_by_field_name("superclass").is_some(),
    )
}

fn go_import<'t>(root: Node<'_>, text: &'t str, name: &str) -> Option<(&'t str, bool)> {
    let mut found = None;
    for item in root
        .named_children(&mut root.walk())
        .filter(|n| n.kind() == "import_declaration")
    {
        let list = item
            .named_children(&mut item.walk())
            .find(|n| n.kind() == "import_spec_list")
            .unwrap_or(item);
        for spec in list
            .named_children(&mut list.walk())
            .filter(|n| n.kind() == "import_spec")
        {
            let path = spec.child_by_field_name("path")?;
            let path = text[path.byte_range()].trim_matches(['"', '`']);
            let alias = spec
                .child_by_field_name("name")
                .map(|n| &text[n.byte_range()]);
            if alias.or_else(|| path.rsplit('/').next()) == Some(name)
                && found.replace((path, alias.is_some())).is_some()
            {
                return None;
            }
        }
    }
    found
}

// A local receiver can hide the package even if its import has an alias.
fn shadowed_package(receiver: Node<'_>, text: &str, name: &str) -> bool {
    let Some(function) = std::iter::successors(receiver.parent(), |n| n.parent())
        .find(|n| matches!(n.kind(), "function_declaration" | "method_declaration"))
    else {
        return false;
    };
    let mut cursor = function.walk();
    loop {
        let n = cursor.node();
        if n.start_byte() >= receiver.start_byte() {
            return false;
        }
        let binds = matches!(
            n.kind(),
            "var_spec"
                | "const_spec"
                | "parameter_declaration"
                | "variadic_parameter_declaration"
                | "type_spec"
                | "type_parameter_declaration"
        ) && n
            .children_by_field_name("name", &mut n.walk())
            .any(|id| &text[id.byte_range()] == name);
        let assigned = matches!(
            n.kind(),
            "short_var_declaration" | "range_clause" | "receive_statement"
        ) && n.child_by_field_name("left").is_some_and(|lhs| {
            lhs.named_children(&mut lhs.walk())
                .any(|id| &text[id.byte_range()] == name)
        });
        // An earlier sibling block is out of scope. A declaration also
        // cannot hide its own initializer (e.g. bytes := bytes.NewBuffer(...)).
        if (binds || assigned)
            && n.end_byte() <= receiver.start_byte()
            && std::iter::successors(n.parent(), |n| n.parent())
                .find(|n| {
                    matches!(
                        n.kind(),
                        "block"
                            | "if_statement"
                            | "for_statement"
                            | "type_switch_statement"
                            | "expression_switch_statement"
                            | "communication_case"
                            | "func_literal"
                            | "method_declaration"
                            | "function_declaration"
                    )
                })
                .is_some_and(|scope| scope.byte_range().contains(&receiver.start_byte()))
        {
            return true;
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
        }
    }
}

fn go_directory(
    q: &Request,
    project: &Project,
    import: &str,
    cancel: &Cancel,
) -> Result<PathBuf, &'static str> {
    if import.split('/').any(|part| {
        matches!(part, "" | "." | "..")
            || part.contains(['\\', ':'])
            || part.eq_ignore_ascii_case(".git")
            || part.eq_ignore_ascii_case("node_modules")
    }) {
        return Err(NONE);
    }
    for dir in q.path.parent().ok_or(NONE)?.ancestors() {
        let Some(config) = read_candidate(q, project, &dir.join("go.mod"), cancel)? else {
            continue;
        };
        let module = config
            .lines()
            .find_map(|line| {
                let mut fields = line.split_whitespace();
                if fields.next()? == "module" {
                    fields.next()
                } else {
                    None
                }
            })
            .ok_or(NONE)?
            .trim_matches(['"', '`']);
        if import == module {
            return Ok(dir.to_owned());
        }
        let sub = import
            .strip_prefix(module)
            .and_then(|s| s.strip_prefix('/'))
            .ok_or(NONE)?;
        let mut dest = dir.to_owned();
        for part in sub.split('/') {
            dest.push(part);
            if read_candidate(q, project, &dest.join("go.mod"), cancel)?.is_some() {
                // A nested module has its own replacement and dependency rules.
                return Err(NONE);
            }
        }
        return Ok(dest);
    }
    Err(NONE)
}

fn go(q: &Request, import: &str, package: Option<&str>, word: &str, cancel: &Cancel) -> Lookup {
    let project = Project::new(&q.root).map_err(|_| FAILED)?;
    let dir = go_directory(q, &project, import, cancel)?;
    let entries = project.children(&dir, cancel).map_err(|_| FAILED)?;
    let mut paths = std::collections::BTreeSet::new();
    for path in entries.iter().map(|e| &e.path).chain(
        q.drafts
            .keys()
            .filter(|p| p.parent() == Some(dir.as_path())),
    ) {
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.ends_with(".go") && !n.starts_with(['.', '_']) && !n.ends_with("_test.go")
        }) {
            paths.insert(path);
        }
    }
    let mut incomplete = paths.len() > MAX_FILES;
    let mut targets = vec![];
    let mut conditional = false;
    let mut total = 0;
    for path in paths.into_iter().take(MAX_FILES) {
        if cancel.cancelled() {
            return Err(NONE);
        }
        let Ok(Some(text)) = read_candidate(q, &project, path, cancel) else {
            incomplete = true;
            continue;
        };
        total += text.len();
        if total > MAX_BYTES {
            incomplete = true;
            break;
        }
        if !text.contains(word) {
            continue;
        }
        let tree = parse("go", &text).ok_or(FAILED)?;
        let root = tree.root_node();
        let Some(pkg) = root
            .named_children(&mut root.walk())
            .find(|n| n.kind() == "package_clause")
        else {
            incomplete = true;
            continue;
        };
        let Some(pkg_name) = pkg.named_child(0) else {
            incomplete = true;
            continue;
        };
        if package.is_some_and(|expected| &text[pkg_name.byte_range()] != expected) {
            incomplete = true;
            continue;
        }
        incomplete |= root.has_error();
        for item in root.named_children(&mut root.walk()) {
            if item.kind() != "function_declaration" || !named(item, &text, word) {
                continue;
            }
            let name = item.child_by_field_name("name").ok_or(NONE)?;
            // Do not guess active build tags or GOOS/GOARCH filename suffixes.
            conditional |= text[..pkg.start_byte()]
                .lines()
                .any(|l| l.trim().starts_with("//go:build") || l.trim().starts_with("// +build"))
                || path
                    .file_stem()
                    .is_some_and(|s| s.to_string_lossy().contains('_'));
            targets.push(target(path, &text, item, name, false));
            if targets.len() == MAX_TARGETS {
                return resolved(targets, true, true);
            }
        }
    }
    if cancel.cancelled() {
        return Err(NONE);
    }
    resolved(targets, incomplete, conditional)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("plico-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (file, content) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap()
        }
        root
    }

    fn query(root: &Path, path: &str, text: &str, word: &str, drafts: &[(&str, &str)]) -> Lookup {
        let q = Request {
            root: root.to_owned(),
            path: path.into(),
            scope: Scope::Working,
            text: text.into(),
            offset: text.rfind(word).unwrap() + 1,
            drafts: Arc::new(
                drafts
                    .iter()
                    .map(|(p, t)| (PathBuf::from(p), Rope::from_str(t)))
                    .collect(),
            ),
        };
        super::super::resolve(q, &Cancel::default())
    }

    #[test]
    fn go_import_checks_alias_shadowing_and_build_variants() {
        let root = fixture(
            "go-imports",
            &[
                ("go.mod", "module example.io/acme\n"),
                ("tool/run.go", "package tool\nfunc Run() {}\n"),
                (
                    "tool/helper.go",
                    "package tool\ntype T struct{}\nfunc(t T) Run() {}\n",
                ),
                ("tool/run_test.go", "package tool_test\nfunc Run() {}\n"),
                ("other/run.go", "package other\nfunc Run() {}\n"),
            ],
        );
        let lookup = |body: &str| {
            query(
                &root,
                "entry.go",
                &format!(
                    "package main\nimport a \"example.io/acme/tool\"\nfunc main() {{ {body} }}\n"
                ),
                "Run",
                &[],
            )
        };
        let one = lookup("a.Run()").unwrap();
        assert_eq!(one.targets[0].path, Path::new("tool/run.go"));
        assert!(!one.choose);
        assert!(!lookup("a := a.Run()").unwrap().choose);
        assert!(
            !lookup("if b { a := makeOther(); a.Run() }; a.Run()")
                .unwrap()
                .choose
        );
        assert!(lookup("a := makeOther(); a.Run()").is_err());
        fs::write(
            root.join("tool/run.go"),
            "//go:build x\n\npackage tool\nfunc Run() {}\n",
        )
        .unwrap();
        assert!(lookup("a.Run()").unwrap().choose);
        fs::write(
            root.join("tool/alternative.go"),
            "//go:build !x\n\npackage tool\nfunc Run() {}\n",
        )
        .unwrap();
        let both = lookup("a.Run()").unwrap();
        assert!(both.choose);
        assert_eq!(both.targets.len(), 2);
        fs::write(root.join("tool/go.mod"), "module example.io/other\n").unwrap();
        assert!(lookup("a.Run()").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn java_static_import_checks_owner_visibility_overloads_and_drafts() {
        let path = "src/lib/Tools.java";
        let root = fixture(
            "java-imports",
            &[
                (
                    path,
                    "package lib; public class Tools { public static void go() {} class Inner { public static void go() {} } }",
                ),
                (
                    "src/other/Tools.java",
                    "package other; public class Tools { public static void go() {} }",
                ),
            ],
        );
        let lookup = |drafts: &[(&str, &str)]| {
            query(
                &root,
                "src/app/Main.java",
                "package app; import static lib.Tools.go; class Main {void run() {go();}}",
                "go",
                drafts,
            )
        };
        let result = lookup(&[]).unwrap();
        assert!(!result.choose);
        assert_eq!(result.targets[0].path, Path::new(path));
        let draft = "package lib;\npublic class Tools {\n public static void go() {}\n public static void go(int i) {}\n}";
        let overloads = lookup(&[(path, draft)]).unwrap();
        assert!(overloads.choose);
        assert_eq!(overloads.targets.len(), 2);
        assert_eq!(overloads.targets[0].line, 2);
        assert!(
            lookup(&[(
                path,
                "package lib; public class Tools { private static void go() {} }"
            )])
            .is_err()
        );
        assert!(
            lookup(&[(
                path,
                "package other; public class Tools { public static void go() {} }"
            )])
            .is_err()
        );
        fs::write(root.join(".gitignore"), "src/lib/Tools.java\n").unwrap();
        assert!(lookup(&[]).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
