//! Conventional Java source roots are a bounded fast path, not a classpath.
use super::packages::{java_package, named};
use super::*;

pub(super) fn paths(q: &Request, root: Node<'_>, qualified: &str) -> Option<Vec<PathBuf>> {
    let mut dir = q.path.parent()?;
    if let Some(package) = java_package(root, &q.text) {
        for part in package.rsplit('.') {
            if dir.file_name()? != part {
                return None;
            }
            dir = dir.parent()?;
        }
    }
    let mut relative = PathBuf::new();
    for part in qualified.split('.') {
        if part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
        {
            return None;
        }
        relative.push(part);
    }
    relative.set_extension("java");
    let mut candidates = vec![dir.join(&relative)];
    // Test sources see production sources in the same module, never the reverse.
    if dir.ends_with("src/test/java") {
        candidates.push(dir.parent()?.parent()?.join("main/java").join(relative));
    }
    Some(candidates)
}

pub(super) fn import<'t>(
    root: Node<'_>,
    text: &'t str,
    name: &str,
    is_static: bool,
) -> Result<Option<&'t str>, &'static str> {
    let mut found = None;
    for item in root
        .named_children(&mut root.walk())
        .filter(|n| n.kind() == "import_declaration")
    {
        if item.has_error() {
            return Err(NONE);
        }
        let token = |kind| item.children(&mut item.walk()).any(|c| c.kind() == kind);
        if token("static") != is_static || token("asterisk") {
            continue;
        }
        let Some(path) = item
            .named_children(&mut item.walk())
            .find(|n| n.kind() == "scoped_identifier")
        else {
            continue;
        };
        let full = &text[path.byte_range()];
        let Some((owner, _)) = full.rsplit_once('.').filter(|(_, member)| *member == name) else {
            continue;
        };
        let value = if is_static { owner } else { full };
        if found.replace(value).is_some_and(|prev| prev != value) {
            return Err(NONE);
        }
    }
    Ok(found)
}

fn is_type(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration"
    )
}

pub(super) fn local<'a>(
    site: Node<'a>,
    text: &str,
    word: &str,
) -> Result<Option<Node<'a>>, &'static str> {
    for scope in std::iter::successors(site.parent(), |n| n.parent()) {
        if let Some(params) = scope.child_by_field_name("type_parameters")
            && params.named_children(&mut params.walk()).any(|p| {
                p.named_child(0)
                    .is_some_and(|n| &text[n.byte_range()] == word)
            })
        {
            return Err(NONE);
        }
        for decl in scope.named_children(&mut scope.walk()) {
            if is_type(decl)
                && named(decl, text, word)
                && (scope.kind() != "block" || decl.start_byte() < site.start_byte())
            {
                return Ok(Some(decl));
            }
        }
    }
    Ok(None)
}

pub(super) fn resolve(
    q: &Request,
    root: Node<'_>,
    site: Node<'_>,
    word: &str,
    cancel: &Cancel,
) -> Option<Result<Matches, &'static str>> {
    if site.parent()?.kind() == "scoped_type_identifier" {
        return None;
    }
    match local(site, &q.text, word) {
        Ok(Some(decl)) => {
            let name = decl.child_by_field_name("name")?;
            return Some(resolved(
                vec![target(&q.path, &q.text, decl, name, false)],
                root.has_error(),
                false,
            ));
        }
        Err(e) => return Some(Err(e)),
        Ok(None) => {}
    }
    let package = java_package(root, &q.text).unwrap_or("");
    let explicit = import(root, &q.text, word, false);
    let qualified = match explicit {
        Ok(Some(path)) if path.starts_with("java.") => return Some(Err(java::PLATFORM)),
        Ok(Some(path)) => path.to_owned(),
        Ok(None) if package.is_empty() => word.to_owned(),
        Ok(None) => format!("{package}.{word}"),
        Err(err) => return Some(Err(err)),
    };
    let paths = paths(q, root, &qualified)?;
    let package = qualified
        .rsplit_once('.')
        .map_or("", |(package, _)| package);
    let Ok(project) = Project::new(&q.root) else {
        return Some(Err(FAILED));
    };
    let mut hits = Vec::new();
    let mut incomplete = root.has_error();
    let mut found = false;
    for path in paths {
        let text = match read_candidate(q, &project, &path, cancel) {
            Ok(None) => continue,
            Ok(Some(text)) => text,
            Err(e) => return Some(Err(e)),
        };
        found = true;
        let Some(tree) = parse("java", &text) else {
            return Some(Err(FAILED));
        };
        let unit = tree.root_node();
        incomplete |= unit.has_error();
        if java_package(unit, &text).unwrap_or("") != package {
            return Some(Err(NONE));
        }
        for decl in unit
            .named_children(&mut unit.walk())
            .filter(|n| is_type(*n) && named(*n, &text, word))
        {
            let name = decl.child_by_field_name("name")?;
            let mut hit = target(&path, &text, decl, name, false);
            hit.signature = qualified.clone();
            hits.push(hit);
            if hits.len() >= MAX_TARGETS {
                return Some(Err(LIMITED));
            }
        }
    }
    // java.lang is imported on demand. Only short-circuit after checking
    // local declarations, explicit imports and both same-package roots.
    if !found
        && explicit == Ok(None)
        && !incomplete
        && matches!(
            word,
            "String"
                | "Object"
                | "Class"
                | "Boolean"
                | "Byte"
                | "Character"
                | "Short"
                | "Integer"
                | "Long"
                | "Float"
                | "Double"
                | "Void"
                | "Number"
                | "StringBuilder"
                | "StringBuffer"
                | "Throwable"
                | "Exception"
                | "RuntimeException"
                | "IllegalArgumentException"
                | "IllegalStateException"
                | "Runnable"
                | "Thread"
                | "Iterable"
                | "Comparable"
                | "CharSequence"
                | "Enum"
                | "System"
                | "Math"
        )
        && !root.named_children(&mut root.walk()).any(|item| {
            item.kind() == "import_declaration"
                && item
                    .named_children(&mut item.walk())
                    .any(|n| n.kind() == "asterisk")
        })
    {
        return Some(Err(java::PLATFORM));
    }
    // A non-standard module layout may still yield useful choices in the
    // bounded search. Never treat a single textual hit as proof of binding.
    found.then(|| resolved(hits, incomplete, false))
}
