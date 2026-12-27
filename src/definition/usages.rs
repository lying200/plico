//! A declaration is not a reason to jump to itself. Resolve simple calls
//! in the current buffer, and named imports in other open JS/TS buffers.
use super::*;

pub(super) const EMPTY: &str = "No matching calls in this file";
pub(super) const EMPTY_OPEN: &str = "No matching calls in open files";

pub(super) fn from_import(
    q: &Request,
    tree: &Tree,
    name: &str,
    cancel: &Cancel,
) -> Result<Matches, &'static str> {
    let mut targets = vec![];
    calls(
        tree.root_node(),
        &q.path,
        &q.text,
        name,
        None,
        &mut targets,
        cancel,
    );
    if targets.is_empty() {
        return Err(EMPTY);
    }
    Ok(Matches {
        incomplete: targets.len() == MAX_TARGETS,
        choose: true,
        targets,
        usages: true,
        open_files: false,
    })
}

pub(super) fn at_declaration(
    q: &Request,
    tree: &Tree,
    node: Node<'_>,
    name: &str,
    open: &Drafts,
    tab_paths: &[PathBuf],
    cancel: &Cancel,
) -> Option<Result<Matches, &'static str>> {
    let decl = node.parent()?;
    if declaration(decl) != Some(node)
        || !matches!(
            decl.kind(),
            "function_item"
                | "function_declaration"
                | "function_definition"
                | "variable_declarator"
                | "method_declaration"
        )
    {
        return None;
    }
    let external = family(file_language(&q.path)) == "javascript"
        && q.scope == Scope::Working
        && std::iter::successors(decl.parent(), |n| n.parent())
            .take(2)
            .any(|n| n.kind() == "export_statement");
    let mut targets = Vec::new();
    let scope = std::iter::successors(decl.parent(), |n| n.parent())
        .find(|p| {
            matches!(
                p.kind(),
                "block" | "statement_block" | "class_body" | "declaration_list" | "function_body"
            )
        })
        .unwrap_or_else(|| tree.root_node());
    calls(
        scope,
        &q.path,
        &q.text,
        name,
        Some(node.start_byte()),
        &mut targets,
        cancel,
    );
    let mut incomplete = false;
    if external && (!open.is_empty() || !tab_paths.is_empty()) {
        let mut bytes = 0;
        let mut paths = open
            .keys()
            .chain(tab_paths)
            .filter(|p| **p != q.path && family(file_language(p)) == "javascript")
            .collect::<Vec<_>>();
        paths.sort_unstable();
        paths.dedup();
        let project = std::cell::LazyCell::new(|| Project::new(&q.root));
        for (i, path) in paths.into_iter().enumerate() {
            if i >= MAX_FILES || targets.len() >= MAX_TARGETS || cancel.cancelled() {
                incomplete = true;
                break;
            }
            // A clean inactive tab may no longer have an editor. Read just
            // that path in the worker, never replacing an in-memory draft.
            match worktree_search::definitions::allows_draft(&q.root, path, cancel) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            }
            let source = open.get(path).or_else(|| q.drafts.get(path));
            let body = match source {
                Some(text) if text.len() <= MAX_SOURCE => text.to_string(),
                None => match project
                    .as_ref()
                    .ok()
                    .and_then(|p| p.read(path, cancel).ok())
                {
                    Some(Content::Text(text)) if text.len() <= MAX_SOURCE => text,
                    _ => {
                        incomplete = true;
                        continue;
                    }
                },
                _ => {
                    incomplete = true;
                    continue;
                }
            };
            bytes += body.len();
            if bytes > MAX_BYTES {
                incomplete = true;
                break;
            }
            if !body.contains(name) {
                continue;
            }
            let Some(other) = parse(file_language(path), &body) else {
                incomplete = true;
                continue;
            };
            for local in javascript::import_names(other.root_node(), path, &body, q, name, cancel) {
                calls(
                    other.root_node(),
                    path,
                    &body,
                    local,
                    None,
                    &mut targets,
                    cancel,
                );
            }
        }
    }
    if cancel.cancelled() {
        return Some(Err(NONE));
    }
    if targets.is_empty() {
        return Some(Err(if incomplete {
            LIMITED
        } else if external {
            EMPTY_OPEN
        } else {
            EMPTY
        }));
    }
    targets.sort_by_key(|t| (t.path != q.path, t.path.clone(), t.line, t.column));
    incomplete |= targets.len() >= MAX_TARGETS;
    targets.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.column == b.column);
    Some(Ok(Matches {
        incomplete,
        choose: true,
        targets,
        usages: true,
        open_files: external,
    }))
}

fn calls(
    scope: Node<'_>,
    path: &Path,
    text: &str,
    name: &str,
    expected: Option<usize>,
    out: &mut Vec<Target>,
    cancel: &Cancel,
) {
    let mut walk = scope.walk();
    loop {
        if out.len() >= MAX_TARGETS || cancel.cancelled() {
            return;
        }
        let n = walk.node();
        let callee = match n.kind() {
            "call_expression" | "call" => n.child_by_field_name("function"),
            "method_invocation" if n.child_by_field_name("object").is_none() => {
                n.child_by_field_name("name")
            }
            _ => None,
        };
        if let Some(f) = callee
            && identifier(f)
            && &text[f.byte_range()] == name
            && !shadowed(f, text, name)
        {
            let matches_binding = family(file_language(path)) != "javascript"
                || javascript::local(f, text, name, cancel).is_ok_and(|bindings| match expected {
                    Some(offset) => bindings.len() == 1 && bindings[0].1.start_byte() == offset,
                    None => bindings.is_empty(),
                });
            if matches_binding {
                let mut item = target(path, text, n, f, false);
                let start = f.start_byte() - f.start_position().column;
                item.signature = text[start..]
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(100)
                    .collect();
                out.push(item);
            }
        }
        if walk.goto_first_child() {
            continue;
        }
        while !walk.goto_next_sibling() {
            if !walk.goto_parent() {
                return;
            }
        }
    }
}
