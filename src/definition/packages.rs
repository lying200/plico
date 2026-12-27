//! Explicit Go imports and package helpers shared with Java resolution.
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
        _ => None,
    }
}

pub(super) fn named(node: Node<'_>, text: &str, name: &str) -> bool {
    node.child_by_field_name("name")
        .is_some_and(|n| &text[n.byte_range()] == name)
}

pub(super) fn java_package<'t>(root: Node<'_>, text: &'t str) -> Option<&'t str> {
    let package = root
        .named_children(&mut root.walk())
        .find(|n| n.kind() == "package_declaration")?;
    let name = package
        .named_children(&mut package.walk())
        .find(|n| matches!(n.kind(), "scoped_identifier" | "identifier"))?;
    text.get(name.byte_range())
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
    fn java_type_resolution_checks_source_sets_package_and_live_declaration() {
        let caller = "core/src/test/java/env/Tests.java";
        let src = "core/src/main/java/env/Settings.java";
        let alt = "core/src/test/java/env/Settings.java";
        let root = fixture(
            "java-source-sets",
            &[
                (caller, "package env; class Tests {}"),
                (src, "package env; public class Settings {}"),
                (
                    "core/src/main/java/api/Settings.java",
                    "package api; public interface Settings {}",
                ),
                (
                    "other/src/main/java/env/Settings.java",
                    "package env; public class Settings {}",
                ),
            ],
        );
        let check =
            |body: &str, drafts: &[(&str, &str)]| query(&root, caller, body, "Settings", drafts);
        let source = "package env; class Tests { Settings x; }";
        let builtin = "package env; class Tests { String value; }";
        let string_path = "core/src/main/java/env/String.java";
        assert_eq!(
            query(&root, caller, builtin, "String", &[]).err(),
            Some(java::PLATFORM)
        );
        let hit = query(
            &root,
            caller,
            builtin,
            "String",
            &[(string_path, "package env; class String {}")],
        )
        .unwrap();
        assert_eq!(hit.targets[0].path, Path::new(string_path));
        let hit = check(
            source,
            &[(src, "package env;\n\npublic record Settings(int n) {}")],
        )
        .unwrap();
        assert!(!hit.choose && !hit.incomplete);
        assert_eq!(hit.targets[0].path, Path::new(src));
        assert_eq!(hit.targets[0].line, 2);
        assert_eq!(
            check(source, &[(src, "package wrong; class Settings {}")]).err(),
            Some(NONE)
        );
        assert_eq!(
            check(source, &[(src, "package env; class Different {}")]).err(),
            Some(NONE)
        );
        let hit = check(
            "package env; import api.Settings; class Tests { Settings x; }",
            &[],
        )
        .unwrap();
        assert!(!hit.choose && hit.targets[0].path.ends_with("api/Settings.java"));
        assert_eq!(
            check("package env; class Tests<Settings> { Settings x; }", &[]).err(),
            Some(NONE)
        );
        let hit = check(source, &[(alt, "package env; class Settings {}")]).unwrap();
        assert!(hit.choose && hit.targets.len() == 2);
        fs::write(
            root.join(".gitignore"),
            "core/src/main/java/env/Settings.java\n",
        )
        .unwrap();
        assert_eq!(check(source, &[]).err(), Some(FAILED));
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
        assert!(!overloads.choose);
        assert_eq!(overloads.targets.len(), 1);
        assert_eq!(overloads.targets[0].line, 2);
        assert_eq!(overloads.targets[0].signature, "Tools.go()");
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

    #[test]
    fn java_anonymous_platform_initializers_never_use_project_name_search() {
        let source = r#"package org.springframework.core.env;
import java.util.Properties;
import static org.assertj.core.api.Assertions.assertThat;
class PropertySourceTests {
    void propertySources() {
        Properties props1 = new Properties() {{
            setProperty("a", "b");
        }};
        Properties props2 = new Properties() {{
            setProperty("c", "d");
        }};
        Properties props = new Properties();
        props.setProperty("a", "b");
    }
}"#;
        let root = fixture(
            "java-platform",
            &[(
                "src/other/Bean.java",
                "package other; class Bean { void setProperty(String key, String value) {} }",
            )],
        );
        // Even with no directory to search (or an unrelated exact match), the
        // only answer must come from the import in this document.
        for dir in [root.join("nonexistent"), root.clone()] {
            for word in [
                "setProperty(\"a\", \"b\");\n        }}",
                "setProperty(\"c\"",
                "setProperty",
            ] {
                assert_eq!(
                    query(
                        &dir,
                        "src/org/springframework/core/env/PropertySourceTests.java",
                        source,
                        word,
                        &[]
                    )
                    .err(),
                    Some(java::PLATFORM)
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn java_anonymous_override_local_type_and_outer_method_are_not_lost() {
        let lookup = |body: &str| {
            query(
                Path::new(""),
                "Main.java",
                &format!("import java.util.ArrayList; class Main {{ {body} }}"),
                "clear(",
                &[],
            )
        };
        let own = lookup("void f(){ new ArrayList<String>() { @Override public void clear() {} { clear(); } }; }").unwrap();
        assert!(!own.choose);
        assert_eq!(own.targets[0].signature, "ArrayList<String>.clear()");
        let local = lookup("void f(){ class ArrayList { public void clear() {} } new ArrayList() {{ clear(); }}; }").unwrap();
        assert!(!local.choose);
        assert_eq!(local.targets[0].signature, "ArrayList.clear()");
        let outer =
            lookup("void clear() {} void f(){ new ArrayList<String>() {{ clear(); }}; }").unwrap();
        assert!(outer.choose);
        assert_eq!(outer.targets[0].signature, "Main.clear()");
        assert_eq!(
            lookup("void f(){ new ArrayList<String>() {{ this.clear(); }}; }").err(),
            Some(java::PLATFORM)
        );
        assert_eq!(lookup("void f(){ ArrayList<String> a = new ArrayList<>(); class ArrayList { void clear() {} } a.clear(); }").err(), Some(java::PLATFORM));
        assert_eq!(
            lookup("<ArrayList> void f(ArrayList a) { a.clear(); }").err(),
            Some(NONE)
        );
    }

    #[test]
    fn java_scope_hides_fields_and_inherited_overloads_are_not_unique() {
        let lookup = |body: &str| query(Path::new(""), "Demo.java", body, "run(", &[]);
        let call = "class A {void run(String s){}} class B extends A {void run(Integer i){} void call(){run(\"x\");}}";
        let result = lookup(call).unwrap();
        assert!(result.choose);
        assert_eq!(result.targets.len(), 2);
        let types = "class A {void run(){}} class B {void run(){}}";
        let loop_call =
            format!("{types} class C {{ A x; void f(B[] xs) {{ for(B x : xs) x.run(); }} }}");
        let hit = lookup(&loop_call).unwrap();
        assert!(!hit.choose);
        assert_eq!(hit.targets[0].signature, "B.run()");
        let lambda =
            format!("{types} class C {{ A x; void f() {{ list.forEach(x -> x.run()); }} }}");
        assert_eq!(lookup(&lambda).err(), Some(NONE));
    }

    #[test]
    fn java_buffer_and_history_resolve_local_receivers_without_working_tree_matches() {
        for (site, signature) in [
            ("helper();", "Main.helper()"),
            ("super.run();", "Parent.run()"),
            ("this.task.run();", "Task.run()"),
            ("new Task().run();", "Task.run()"),
        ] {
            let source = format!(
                "class Parent {{ void run() {{}} }}
                 class Task {{ void run() {{}} }}
                 class Main extends Parent {{
                     Task task;
                     void helper() {{}}
                     void f(int helper, Parent task) {{ {site} }}
                 }}"
            );
            for scope in [Scope::Buffer, Scope::Revision("a".repeat(40))] {
                let request = Request {
                    root: PathBuf::new(),
                    path: "Main.java".into(),
                    scope,
                    offset: source.rfind("();").unwrap() - 1,
                    text: source.clone(),
                    drafts: Drafts::default(),
                };
                let hit = super::super::resolve(request, &Cancel::default()).unwrap();
                assert_eq!(hit.targets.len(), 1);
                assert_eq!(hit.targets[0].signature, signature);
            }
        }
    }

    #[test]
    fn java_receiver_limits_overloads_and_preserves_ambiguous_varargs() {
        let path = "src/app/Worker.java";
        let root = fixture(
            "java-overloads",
            &[(path, "package app; class Worker { void run() {} }")],
        );
        let draft = "package app;
class Worker {
    @Deprecated
    public void run(final String name) {}
    void run(int a) {}
    void run(@Deprecated Object... items) {}
    void run(int n, int b) {}
    private void run(long id) {}
    class Inner { void run(boolean b) {} }
}";
        let result = query(
            &root, "src/app/Main.java",
            "package app; class Main { void run(Object x) {} void f(Worker task){ task.run(/* args */ value); } }",
            "run(", &[(path, draft)],
        ).unwrap();
        assert!(result.choose);
        assert_eq!(
            result
                .targets
                .iter()
                .map(|t| t.signature.as_str())
                .collect::<Vec<_>>(),
            [
                "Worker.run(String)",
                "Worker.run(int)",
                "Worker.run(Object...)"
            ],
        );
        assert!(result.targets.iter().all(|t| t.path == Path::new(path)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn java_test_and_production_types_never_resolve_by_path_order() {
        let main = "core/src/main/java/util/Tool.java";
        let test = "core/src/test/java/util/Tool.java";
        let source = "package util; public class Tool { public static void run() {} }";
        let root = fixture(
            "java-roots",
            &[
                (main, source),
                ("other/src/main/java/util/Tool.java", source),
            ],
        );
        let lookup = |drafts: &[(&str, &str)]| {
            query(
                &root,
                "core/src/test/java/app/ToolTest.java",
                "package app; import util.Tool; class ToolTest { void test(){ Tool.run(); } }",
                "run(",
                drafts,
            )
            .unwrap()
        };
        let production = lookup(&[]);
        assert!(!production.choose);
        assert_eq!(production.targets[0].path, Path::new(main));
        fs::create_dir_all(root.join(test).parent().unwrap()).unwrap();
        fs::write(root.join(test), source).unwrap();
        let both = lookup(&[]);
        assert!(both.choose);
        assert_eq!(both.targets.len(), 2);
        let shadow = lookup(&[(test, "package util; public class Tool {}")]);
        assert!(shadow.choose);
        assert_eq!(shadow.targets.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
