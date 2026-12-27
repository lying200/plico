//! Exact import paths only. No repository-wide negative inference from a miss.
use super::*;
use imports::Alias;

pub(super) fn imported(
    q: &Request,
    root: Node<'_>,
    lang: &str,
    binding: &Alias<'_>,
    cancel: &Cancel,
) -> Option<Result<Matches, &'static str>> {
    let module = binding.module;
    let dir = q.path.parent()?;
    let candidates = match family(lang) {
        "javascript" if module.starts_with("./") || module.starts_with("../") => {
            return Some(javascript::relative(q, binding, cancel));
        }
        "python" if module.starts_with('.') => {
            let mut base = dir;
            for _ in 1..module.bytes().take_while(|c| *c == b'.').count() {
                let Some(parent) = base.parent() else {
                    return Some(Err(NONE));
                };
                base = parent;
            }
            let rest = module.trim_start_matches('.');
            if rest.is_empty() {
                return None;
            }
            let path = rest.split('.').fold(base.to_owned(), |p, c| p.join(c));
            vec![
                path.with_extension("py"),
                path.join("__init__.py"),
                path.with_extension("pyi"),
            ]
        }
        // Only follow crate-relative modules from a crate root with a
        // conventional out-of-line mod declaration. A renamed local module
        // or external crate needs the ordinary candidate path.
        "rust" if matches!(q.path.file_name()?.to_str()?, "lib.rs" | "main.rs") => {
            let m = module.strip_prefix("crate::")?;
            let mut cursor = root.walk();
            let mut modules = root.named_children(&mut cursor).filter(|item| {
                item.kind() == "mod_item"
                    && item
                        .child_by_field_name("name")
                        .is_some_and(|n| &q.text[n.byte_range()] == m)
            });
            let item = modules.next()?;
            if modules.next().is_some()
                || item.has_error()
                || item.child_by_field_name("body").is_some()
                || std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling())
                    .find(|n| !matches!(n.kind(), "line_comment" | "block_comment"))
                    .is_some_and(|n| n.kind() == "attribute_item")
            {
                return None;
            }
            let base = dir.join(m);
            vec![base.with_extension("rs"), base.join("mod.rs")]
        }
        _ => return None,
    };
    Some(files(q, binding.name, &candidates, cancel))
}

fn files(
    q: &Request,
    name: &str,
    paths: &[PathBuf],
    cancel: &Cancel,
) -> Result<Matches, &'static str> {
    let project = Project::new(&q.root).map_err(|_| FAILED)?;
    let mut targets = Vec::new();
    let mut sources = 0;
    let mut incomplete = false;
    for path in paths {
        let body = match read_candidate(q, &project, path, cancel) {
            Ok(Some(body)) => body,
            Ok(None) => continue,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        sources += 1;
        let tree = parse(file_language(path), &body).ok_or(FAILED)?;
        scan(&tree, path, &body, name, None, &mut targets, cancel);
    }
    if cancel.cancelled() {
        return Err(NONE);
    }
    targets.retain(|t| !t.scoped);
    resolved(targets, incomplete, sources > 1)
}
