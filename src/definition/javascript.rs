//! Resolve explicit ESM bindings without evaluating package code or scanning dependencies.
use super::*;
use imports::Alias;

pub(super) const BUILTIN: &str = "Node.js built-in module: no local declaration found";

// Follow the binding side of destructuring only. In { save: fn = save },
// neither the property key nor the default expression introduces "save".
fn binds(pattern: Node<'_>, text: &str, name: &str) -> bool {
    if pattern.kind() == "identifier" {
        return &text[pattern.byte_range()] == name;
    }
    let mut pending = vec![pattern];
    while let Some(n) = pending.pop() {
        match n.kind() {
            "object_pattern" | "array_pattern" | "rest_pattern" | "formal_parameters" => {
                pending.extend(n.named_children(&mut n.walk()));
            }
            "required_parameter" | "optional_parameter" => {
                pending.extend(n.child_by_field_name("pattern"));
            }
            "pair_pattern" => pending.extend(n.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => {
                pending.extend(n.child_by_field_name("left"));
            }
            "identifier" | "shorthand_property_identifier_pattern"
                if &text[n.byte_range()] == name =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

// Only declarations directly belonging to a lexical scope can hide its
// imports. Function declarations may appear after a call in the same block.
pub(super) fn local<'a>(
    node: Node<'a>,
    text: &str,
    name: &str,
    cancel: &Cancel,
) -> Result<Vec<(Node<'a>, Node<'a>)>, &'static str> {
    for parent in std::iter::successors(node.parent(), |p| p.parent()) {
        let parameter = match parent.kind() {
            "for_in_statement" => parent.child_by_field_name("left"),
            _ => parent
                .child_by_field_name("parameter")
                .or_else(|| parent.child_by_field_name("parameters")),
        };
        if parameter.is_some_and(|p| binds(p, text, name)) {
            return Err(NONE);
        }
        if !matches!(parent.kind(), "program" | "statement_block") {
            continue;
        }
        let mut found = Vec::new();
        let mut record = |item: Node<'a>| {
            if found.len() < MAX_TARGETS
                && let Some(id) = declaration(item)
                && &text[id.byte_range()] == name
            {
                found.push((item, id))
            }
        };
        let mut walk = parent.walk();
        for stmt in parent.named_children(&mut walk) {
            if cancel.cancelled() {
                return Err(NONE);
            }
            let item = if stmt.kind() == "export_statement" {
                let Some(decl) = stmt.child_by_field_name("declaration") else {
                    continue;
                };
                decl
            } else {
                stmt
            };
            if matches!(item.kind(), "lexical_declaration" | "variable_declaration") {
                for d in item.named_children(&mut item.walk()) {
                    if d.child_by_field_name("name")
                        .is_some_and(|n| binds(n, text, name))
                        && declaration(d).is_none()
                    {
                        return Err(NONE);
                    }
                    record(d)
                }
            } else {
                record(item)
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

pub(super) fn import_names<'a>(
    root: Node<'_>,
    from: &Path,
    text: &'a str,
    q: &Request,
    name: &str,
    cancel: &Cancel,
) -> Vec<&'a str> {
    let mut names = vec![];
    let mut walk = root.walk();
    for stmt in root
        .named_children(&mut walk)
        .filter(|n| n.kind() == "import_statement" && !n.has_error())
    {
        let Some(source) = stmt.child_by_field_name("source") else {
            continue;
        };
        let module = text[source.byte_range()].trim_matches(['\'', '"']);
        let Ok(paths) = module_paths(from, module) else {
            continue;
        };
        if !paths.contains(&q.path) {
            continue;
        }
        let Ok(project) = Project::new(&q.root) else {
            continue;
        };
        if paths.iter().any(|p| {
            p != &q.path
                && (q.drafts.contains_key(p) || project.is_source_file(p, cancel).unwrap_or(true))
        }) {
            continue;
        }
        let mut c = stmt.walk();
        for clause in stmt
            .named_children(&mut c)
            .filter(|n| n.kind() == "import_clause")
        {
            let mut items = clause.walk();
            for list in clause
                .named_children(&mut items)
                .filter(|n| n.kind() == "named_imports")
            {
                let mut specs = list.walk();
                for spec in list.named_children(&mut specs) {
                    if let Some(original) = spec.child_by_field_name("name")
                        && &text[original.byte_range()] == name
                    {
                        names.push(
                            &text[spec
                                .child_by_field_name("alias")
                                .unwrap_or(original)
                                .byte_range()],
                        );
                    }
                }
            }
        }
    }
    names
}

/// Resolve relative components lexically. Project::read checks every component
/// for links and Git metadata before opening a file.
fn module_paths(from: &Path, module: &str) -> Result<Vec<PathBuf>, &'static str> {
    if !module.starts_with("./") && !module.starts_with("../") {
        return Err(NONE);
    }
    let mut base = from.parent().ok_or(NONE)?.to_owned();
    for part in module.split('/') {
        match part {
            "." => {}
            ".." if base.pop() => {}
            ".." => return Err(NONE),
            "" => {}
            s if s.contains(['\\', ':', '\0', '?', '#'])
                || s.eq_ignore_ascii_case(".git")
                || s.eq_ignore_ascii_case("node_modules") =>
            {
                return Err(NONE);
            }
            s => base.push(s),
        }
    }
    let ext = base.extension().and_then(|s| s.to_str());
    let mut paths = vec![base.clone()];
    match ext {
        Some("ts" | "tsx" | "mts" | "cts") => {}
        Some("js" | "jsx") => {
            paths.extend(["ts", "tsx", "d.ts"].map(|ext| base.with_extension(ext)))
        }
        Some("mjs") => paths.extend(["mts", "d.mts"].map(|ext| base.with_extension(ext))),
        Some("cjs") => paths.extend(["cts", "d.cts"].map(|ext| base.with_extension(ext))),
        _ => {
            paths.clear();
            for source in [&base, &base.join("index")] {
                for ext in [
                    ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mts", ".mjs", ".cts", ".cjs",
                ] {
                    let mut file = source.as_os_str().to_owned();
                    file.push(ext);
                    paths.push(file.into());
                }
            }
        }
    }
    Ok(paths)
}

pub(super) fn relative(
    q: &Request,
    binding: &Alias<'_>,
    cancel: &Cancel,
) -> Result<Matches, &'static str> {
    let project = Project::new(&q.root).map_err(|_| FAILED)?;
    let mut pending = vec![(
        q.path.clone(),
        binding.module.to_owned(),
        binding.name.to_owned(),
        0usize,
    )];
    let mut targets = vec![];
    let mut ambiguous = false;
    let mut visited = std::collections::HashSet::new();
    let mut partial = false;
    let mut bytes = 0;
    // A named re-export is still an explicit edge. Share one file/byte
    // budget across hops, and never chase a cycle into a global name search.
    while let Some((from, module, name, depth)) = pending.pop() {
        let mut sources = 0;
        for path in module_paths(&from, &module)? {
            if cancel.cancelled() {
                return Err(NONE);
            }
            let text = match read_candidate(q, &project, &path, cancel) {
                Ok(Some(body)) => body,
                Ok(None) => continue,
                Err(_) => {
                    partial = true;
                    continue;
                }
            };
            sources += 1;
            if !visited.insert((path.clone(), name.clone()))
                || visited.len() > MAX_FILES
                || depth > 6
            {
                return Err(LIMITED);
            }
            bytes += text.len();
            if bytes > MAX_BYTES {
                partial = true;
                break;
            }
            let Some(tree) = parse(file_language(&path), &text) else {
                partial = true;
                continue;
            };
            let mut cursor = tree.walk();
            // Only exports of this module qualify. An object property or a
            // similarly named function nested inside a different export does not.
            for item in tree
                .root_node()
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "export_statement")
            {
                if let Some(clause) = item
                    .named_children(&mut item.walk())
                    .find(|n| n.kind() == "export_clause")
                {
                    for spec in clause.named_children(&mut clause.walk()) {
                        let Some(id) = spec.child_by_field_name("name") else {
                            continue;
                        };
                        let alias = spec.child_by_field_name("alias").unwrap_or(id);
                        if text[alias.byte_range()] != name {
                            continue;
                        }
                        let original = &text[id.byte_range()];
                        if let Some(source) = item.child_by_field_name("source") {
                            let next = text[source.byte_range()].trim_matches(['\'', '"']);
                            if pending.len() >= MAX_FILES {
                                return Err(LIMITED);
                            }
                            pending.push((
                                path.clone(),
                                next.to_owned(),
                                original.to_owned(),
                                depth + 1,
                            ));
                        } else {
                            for (decl, label) in local(id, &text, original, cancel)? {
                                targets.push(target(&path, &text, decl, label, false));
                                if targets.len() >= MAX_TARGETS {
                                    return resolved(targets, true, true);
                                }
                            }
                        }
                    }
                    continue;
                }
                let Some(decl) = item.child_by_field_name("declaration") else {
                    continue;
                };
                if text[item.start_byte()..decl.start_byte()]
                    .split_whitespace()
                    .any(|s| s == "default")
                {
                    continue;
                }
                let mut add = |d: Node<'_>| {
                    if let Some(id) = declaration(d)
                        && text.get(id.byte_range()) == Some(name.as_str())
                        && !id.is_error()
                        && targets.len() < MAX_TARGETS
                    {
                        targets.push(target(&path, &text, d, id, false));
                    }
                };
                match decl.kind() {
                    "lexical_declaration" | "variable_declaration" => {
                        let mut w = decl.walk();
                        for d in decl.named_children(&mut w) {
                            add(d)
                        }
                    }
                    _ => add(decl),
                }
            }
        }
        ambiguous |= sources > 1;
    }
    resolved(targets, partial, ambiguous)
}

/// Only inspect the exact installed declaration file. Do not use a local
/// dependency for a historical snapshot or redirect to a project homonym.
pub(super) fn builtin(
    q: &Request,
    binding: &Alias<'_>,
    cancel: &Cancel,
) -> Result<Matches, &'static str> {
    let module = binding
        .module
        .strip_prefix("node:")
        .unwrap_or(binding.module);
    if q.scope != Scope::Working
        || module.is_empty()
        || !module.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        return Err(BUILTIN);
    }
    let project = Project::new(&q.root).map_err(|_| FAILED)?;
    for dir in q.path.ancestors().skip(1) {
        if cancel.cancelled() {
            return Err(NONE);
        }
        let path = dir
            .join("node_modules/@types/node")
            .join(format!("{module}.d.ts"));
        if !q.drafts.contains_key(&path)
            && !project.is_source_file(&path, cancel).map_err(|_| FAILED)?
        {
            continue;
        }
        if !worktree_search::definitions::allows_explicit_type(&q.root, &path)
            .map_err(|_| FAILED)?
        {
            return Err(NONE);
        }
        let text = if let Some(draft) = q.drafts.get(&path) {
            if draft.len() > MAX_SOURCE {
                return Err(LIMITED);
            }
            draft.to_string()
        } else {
            let Ok(Content::Text(body)) = project.read(&path, cancel) else {
                return Err(FAILED);
            };
            body
        };
        let tree = parse("typescript", &text).ok_or(FAILED)?;
        let mut walk = tree.walk();
        let mut targets = vec![];
        loop {
            if cancel.cancelled() {
                return Err(NONE);
            }
            let n = walk.node();
            if n.kind() == "function_signature"
                && let Some(name) = n.child_by_field_name("name")
                && &text[name.byte_range()] == binding.name
                && let Some(owner) = n.parent().and_then(|body| body.parent())
                && matches!(owner.kind(), "module" | "internal_module")
                && let Some(id) = owner.child_by_field_name("name")
                && {
                    let owner = text[id.byte_range()].trim_matches(['\'', '"']);
                    owner.strip_prefix("node:").unwrap_or(owner) == module
                }
            {
                targets.push(target(&path, &text, n, name, false));
                if targets.len() >= MAX_TARGETS {
                    break;
                }
            }
            if walk.goto_first_child() {
                continue;
            }
            while !walk.goto_next_sibling() {
                if !walk.goto_parent() {
                    return resolved(targets, false, false);
                }
            }
        }
        return resolved(targets, true, false);
    }
    Err(BUILTIN)
}
