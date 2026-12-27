//! Explicit named imports only. Do not infer a symbol name from a namespace or
//! use the local alias as a fallback when the original declaration is missing.
use super::{Cancel, NONE, Node, Path};

pub(super) struct Alias<'a> {
    pub name: &'a str,
    pub(super) module: &'a str,
}

impl Alias<'_> {
    pub fn matches(&self, caller: &Path, path: &Path) -> bool {
        // A relative JS path can distinguish two files with the same stem.
        if let Some(relative) = self.module.strip_prefix("./") {
            let Some(dir) = caller.parent() else {
                return false;
            };
            let imported = dir.join(relative);
            return imported == path
                || (imported.extension().is_none() && imported == path.with_extension(""));
        }
        let module = self
            .module
            .rsplit([':', '/', '.'])
            .next()
            .unwrap_or_default();
        !module.is_empty() && path.file_stem().is_some_and(|stem| stem == module)
    }
}

fn ancestors(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(node.parent(), |n| n.parent())
}

fn binding<'a>(
    node: Node<'_>,
    text: &'a str,
    word: &str,
) -> Result<Option<Alias<'a>>, &'static str> {
    let read = |n: Node<'_>| &text[n.byte_range()];
    let field = |key| node.child_by_field_name(key);
    // A Python named import is a direct child of the from-statement.
    // The module name itself can also be a dotted_name.
    if node.kind() == "dotted_name"
        && read(node) == word
        && let Some(parent) = node
            .parent()
            .filter(|p| p.kind() == "import_from_statement")
        && let Some(module) = parent.child_by_field_name("module_name")
        && module != node
        && read(module).starts_with('.')
    {
        return Ok(Some(Alias {
            name: read(node),
            module: read(module),
        }));
    }
    let alias = match node.kind() {
        "scoped_identifier" => None,
        "use_as_clause" | "import_specifier" | "aliased_import" => field("alias"),
        "import_alias" => node.named_child(0),
        "using_directive" => field("name"),
        _ => return Ok(None),
    };
    let parent = node.parent().ok_or(NONE)?;
    let original = match node.kind() {
        "import_specifier" => field("name"),
        "scoped_identifier" if parent.kind() == "use_declaration" => field("name"),
        _ => None,
    };
    if alias.or(original).map(read) != Some(word) {
        return Ok(None);
    }
    if node.has_error() {
        return Err(NONE);
    }
    let (name, module) = match node.kind() {
        "scoped_identifier" => (
            read(field("name").ok_or(NONE)?),
            read(field("path").ok_or(NONE)?),
        ),
        "use_as_clause" => {
            let path = field("path").ok_or(NONE)?;
            let name = path.child_by_field_name("name").unwrap_or(path);
            if name.kind() != "identifier" {
                return Err(NONE);
            }
            let module = path.child_by_field_name("path").or_else(|| {
                ancestors(node)
                    .find(|n| n.kind() == "scoped_use_list")?
                    .child_by_field_name("path")
            });
            (read(name), module.map(read).unwrap_or_default())
        }
        "import_specifier" => {
            let source = ancestors(node)
                .find(|n| n.kind() == "import_statement")
                .and_then(|n| n.child_by_field_name("source"))
                .ok_or(NONE)?;
            (
                read(field("name").ok_or(NONE)?),
                read(source).trim_matches(['\'', '"']),
            )
        }
        "aliased_import" if parent.kind() == "import_from_statement" => {
            let module = parent.child_by_field_name("module_name").ok_or(NONE)?;
            (read(field("name").ok_or(NONE)?), read(module))
        }
        "import_alias" | "using_directive" => {
            let path = if node.kind() == "import_alias" {
                parent.named_child(0)
            } else {
                node.named_child(1)
            }
            .ok_or(NONE)?;
            let path = read(path);
            let (module, name) = path.rsplit_once('.').unwrap_or(("", path));
            (name, module)
        }
        _ => return Err(NONE),
    };
    if name.is_empty() || name.len() > 256 || name == "default" {
        return Err(NONE);
    }
    Ok(Some(Alias { name, module }))
}

pub(super) fn alias<'a>(
    node: Node<'_>,
    text: &'a str,
    word: &str,
    cancel: &Cancel,
) -> Result<Option<Alias<'a>>, &'static str> {
    // Walk only imports in enclosing scopes. A use inside a sibling function
    // must not affect this call. The nearest scope takes priority.
    for scope in ancestors(node).filter(|n| {
        matches!(
            n.kind(),
            "source_file"
                | "program"
                | "module"
                | "block"
                | "declaration_list"
                | "compilation_unit"
        )
    }) {
        let mut found = None;
        let mut walk = scope.walk();
        for statement in scope.named_children(&mut walk) {
            if !matches!(
                statement.kind(),
                "use_declaration"
                    | "import_statement"
                    | "import_from_statement"
                    | "import_list"
                    | "import_header"
                    | "using_directive"
            ) {
                continue;
            }
            let mut cursor = statement.walk();
            'import: loop {
                if cancel.cancelled() {
                    return Err(NONE);
                }
                if let Some(alias) = binding(cursor.node(), text, word)?
                    && found.replace(alias).is_some()
                {
                    return Err(NONE);
                }
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break 'import;
                    }
                }
            }
        }
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}
