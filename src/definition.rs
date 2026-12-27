//! Short-lived syntax queries over one editor snapshot and a bounded set of candidate files.
mod direct;
mod imports;
mod java;
mod java_types;
mod javascript;
mod packages;
#[cfg(test)]
mod tests;
mod usages;
use crate::project_view::file_language;
use gpui_kit::component::Rope;
use gpui_kit::component::highlighter::LanguageRegistry;
use plico::{
    combined_changes,
    git::{Cancel, Repository},
    project_files::{Content, Project},
    worktree_search,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tree_sitter::{Node, Parser, Tree};

const MAX_FILES: usize = 64;
const MAX_BYTES: usize = 12 * 1024 * 1024;
const MAX_TARGETS: usize = 60;
const MAX_SOURCE: usize = 2 * 1024 * 1024;
pub const NONE: &str = "Cannot find declaration to go to";
pub const LIMITED: &str = "Too many possible declarations. Narrow the project search scope.";
pub const FAILED: &str = "Could not read definitions in this project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Working,
    Revision(String),
    // Index, conflict or other snapshots with no unambiguous repository revision.
    Buffer,
}

pub type Drafts = Arc<HashMap<PathBuf, Rope>>;

pub struct Request {
    pub root: PathBuf,
    pub path: PathBuf,
    pub scope: Scope,
    pub text: String,
    pub offset: usize,
    pub drafts: Drafts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
    pub signature: String,
    scoped: bool,
}

pub struct Matches {
    pub targets: Vec<Target>,
    pub choose: bool,
    pub incomplete: bool,
    pub usages: bool,
    pub open_files: bool,
}

fn resolved(
    targets: Vec<Target>,
    incomplete: bool,
    force_choice: bool,
) -> Result<Matches, &'static str> {
    if targets.is_empty() {
        return Err(if incomplete { FAILED } else { NONE });
    }
    Ok(Matches {
        choose: incomplete || force_choice || targets.len() != 1,
        incomplete,
        targets,
        usages: false,
        open_files: false,
    })
}

/// For already-resolved working-tree paths only. A missing path is different
/// from a locked, excluded or linked path: only the former permits probing
/// an alternative extension.
fn read_candidate(
    q: &Request,
    project: &Project,
    path: &Path,
    cancel: &Cancel,
) -> Result<Option<String>, &'static str> {
    if cancel.cancelled() || q.scope != Scope::Working {
        return Err(NONE);
    }
    if !q.drafts.contains_key(path) && !project.is_source_file(path, cancel).map_err(|_| FAILED)? {
        return Ok(None);
    }
    if !worktree_search::definitions::allows_draft(&q.root, path, cancel).map_err(|_| FAILED)? {
        return Err(FAILED);
    }
    let source = if let Some(draft) = q.drafts.get(path) {
        if draft.len() > MAX_SOURCE {
            return Err(LIMITED);
        }
        draft.to_string()
    } else {
        match project.read(path, cancel) {
            Ok(Content::Text(text)) => text,
            _ => return Err(FAILED),
        }
    };
    if source.len() > MAX_SOURCE {
        return Err(LIMITED);
    }
    Ok(Some(source))
}

fn family(language: &str) -> &str {
    match language {
        "typescript" | "tsx" | "javascript" => "javascript",
        "c" | "cpp" => "cpp",
        "kotlin" | "java" => "java",
        _ => language,
    }
}

fn parse(language: &str, text: &str) -> Option<Tree> {
    if text.len() > MAX_SOURCE {
        return None;
    }
    let grammar = LanguageRegistry::singleton().language(language)?.language?;
    let mut parser = Parser::new();
    parser.set_language(&grammar).ok()?;
    parser.parse(text, None)
}

fn identifier(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "simple_identifier"
            | "constant"
            | "name"
            | "property_identifier"
            | "namespace_identifier"
    )
}

/// One syntax snapshot for a Ctrl gesture. No project search or disk I/O.
pub(crate) struct HoverSyntax {
    tree: Tree,
    text: String,
}

impl HoverSyntax {
    pub(crate) fn new(path: &Path, source: &Rope) -> Option<Self> {
        if source.len() > MAX_SOURCE {
            return None;
        }
        let text = source.to_string();
        let tree = parse(file_language(path), &text)?;
        Some(Self { tree, text })
    }

    pub(crate) fn range(&self, offset: usize) -> Option<std::ops::Range<usize>> {
        let (node, _) = symbol(&self.tree, &self.text, offset)?;
        // Keyboard navigation also accepts a caret just after the token.
        node.byte_range()
            .contains(&offset)
            .then(|| node.byte_range())
    }
}

fn symbol<'a>(tree: &'a Tree, text: &'a str, offset: usize) -> Option<(Node<'a>, &'a str)> {
    if !text.is_char_boundary(offset) {
        return None;
    }
    for pos in [Some(offset), offset.checked_sub(1)].into_iter().flatten() {
        if pos >= text.len() {
            continue;
        }
        let Some(node) = tree.root_node().descendant_for_byte_range(pos, pos + 1) else {
            continue;
        };
        if !identifier(node) {
            continue;
        }
        let word = text.get(node.byte_range())?;
        if word.len() > 256 || !word.chars().any(|c| c == '_' || c.is_alphabetic()) {
            continue;
        }
        let mut parent = node.parent();
        while let Some(p) = parent {
            if p.kind().contains("comment")
                || matches!(
                    p.kind(),
                    "string"
                        | "string_literal"
                        | "string_content"
                        | "raw_string_literal"
                        | "interpreted_string_literal"
                        | "char_literal"
                )
            {
                return None;
            }
            parent = p.parent();
        }
        return Some((node, word));
    }
    None
}

fn declaration(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "function_item"
        | "generator_function_declaration"
        | "method_signature"
        | "function_declaration"
        | "function_definition"
        | "function_signature_item"
        | "method_declaration"
        | "method_definition"
        | "method"
        | "singleton_method"
        | "function_signature"
        | "class_declaration"
        | "class_definition"
        | "class_specifier"
        | "class"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "trait_item"
        | "trait_declaration"
        | "struct_item"
        | "struct_specifier"
        | "struct_declaration"
        | "enum_item"
        | "enum_specifier"
        | "enum_declaration"
        | "record_declaration"
        | "object_declaration"
        | "type_item"
        | "type_alias_declaration"
        | "type_spec"
        | "type_alias"
        | "union_item"
        | "type_definition" => {
            if let Some(name) = node.child_by_field_name("name") {
                return Some(name);
            }
            if let Some(mut d) = node.child_by_field_name("declarator") {
                while let Some(child) = d.child_by_field_name("declarator") {
                    d = child
                }
                return Some(d.child_by_field_name("name").unwrap_or(d));
            }
            let mut walk = node.walk();
            node.named_children(&mut walk)
                .find(|child| identifier(*child))
        }
        "variable_declarator"
        | "pair"
        | "field_definition"
        | "public_field_definition"
        | "assignment_expression" => {
            let (name_field, value_field) = match node.kind() {
                "assignment_expression" => ("left", "right"),
                "pair" => ("key", "value"),
                "field_definition" => ("property", "value"),
                _ => ("name", "value"),
            };
            if !matches!(
                node.child_by_field_name(value_field)?.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            ) {
                return None;
            }
            let name = node.child_by_field_name(name_field)?;
            if name.kind() == "member_expression" {
                name.child_by_field_name("property")
            } else {
                Some(name)
            }
        }
        _ => None,
    }
}

// Only a file-level declaration is safe to use from outside its enclosing
// function or type without type information.
fn scoped(mut node: Node<'_>, caller: Option<usize>) -> bool {
    while let Some(parent) = node.parent() {
        if matches!(
            parent.kind(),
            "block"
                | "statement_block"
                | "class_body"
                | "impl_item"
                | "trait_item"
                | "mod_item"
                | "object"
                | "interface_body"
                | "function_body"
                | "namespace_definition"
                | "declaration_list"
                | "class_definition"
        ) {
            return !caller.is_some_and(|offset| parent.byte_range().contains(&offset));
        }
        node = parent;
    }
    false
}

// Check only bindings on the path to the call. A parameter in a sibling
// function must not disable ordinary local jumps.
fn shadowed(mut node: Node<'_>, text: &str, word: &str) -> bool {
    let binds = |n: Node<'_>| {
        let name = n
            .child_by_field_name("pattern")
            .or_else(|| n.child_by_field_name("name"))
            .or_else(|| n.child_by_field_name("left"))
            .unwrap_or(n);
        text.get(name.byte_range()) == Some(word)
    };
    while let Some(parent) = node.parent() {
        if let Some(params) = parent.child_by_field_name("parameters") {
            let mut cursor = params.walk();
            if params.named_children(&mut cursor).any(binds) {
                return true;
            }
        }
        if matches!(
            parent.kind(),
            "block" | "statement_block" | "function_body" | "program" | "module"
        ) {
            let mut cursor = parent.walk();
            for statement in parent
                .named_children(&mut cursor)
                .take_while(|s| s.start_byte() < node.start_byte())
            {
                match statement.kind() {
                    "let_declaration" | "short_var_declaration" if binds(statement) => return true,
                    "lexical_declaration" | "variable_declaration" => {
                        let mut cursor = statement.walk();
                        if statement
                            .named_children(&mut cursor)
                            .any(|n| binds(n) && declaration(n).is_none())
                        {
                            return true;
                        }
                    }
                    "expression_statement"
                        if statement
                            .named_child(0)
                            .is_some_and(|n| n.kind() == "assignment" && binds(n)) =>
                    {
                        return true;
                    }
                    _ => {}
                }
            }
        }
        node = parent;
    }
    false
}

fn target(path: &Path, text: &str, node: Node<'_>, name: Node<'_>, scoped: bool) -> Target {
    let start = name.start_byte();
    let col = name.start_position().column;
    let signature = text[node.start_byte()..node.end_byte()]
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('{')
        .trim_end();
    Target {
        scoped,
        path: path.to_owned(),
        line: name.start_position().row as u32,
        column: text[start - col..start].chars().count() as u32,
        signature: if node.kind() == "method_declaration" && file_language(path) == "java" {
            java::signature(node, text, name)
        } else {
            signature.chars().take(115).collect()
        },
    }
}

fn scan(
    tree: &Tree,
    path: &Path,
    text: &str,
    word: &str,
    caller: Option<usize>,
    out: &mut Vec<Target>,
    cancel: &Cancel,
) {
    let mut cursor = tree.walk();
    loop {
        if cancel.cancelled() || out.len() >= MAX_TARGETS {
            return;
        }
        let node = cursor.node();
        if let Some(name) = declaration(node)
            && text.get(name.byte_range()) == Some(word)
            && !name.is_error()
        {
            out.push(target(path, text, node, name, scoped(node, caller)));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

pub fn snapshot(root: &Path, revision: &str, path: &Path, cancel: &Cancel) -> Option<String> {
    let change = combined_changes::Change {
        before: None,
        after: Some(combined_changes::Revision {
            revision: revision.into(),
            path: path.to_owned(),
        }),
    };
    combined_changes::read_contents(&Repository::new(root.to_owned()), &change, cancel)
        .ok()?
        .after
}

fn candidates(
    q: &Request,
    word: &str,
    cancel: &Cancel,
) -> Result<(Vec<PathBuf>, bool, usize), &'static str> {
    match &q.scope {
        Scope::Buffer => Ok((vec![], false, 0)),
        Scope::Revision(id) => {
            worktree_search::definitions::revision_candidates(&q.root, id, word, cancel)
                .map(|v| (v, false, 0))
                .map_err(|_| FAILED)
        }
        Scope::Working => {
            let mut options = worktree_search::Options::default();
            options.case_sensitive = true;
            let mask = match family(file_language(&q.path)) {
                "rust" => "*.rs",
                "java" => "*.java,*.kt,*.kts",
                "javascript" => "*.ts,*.tsx,*.js,*.jsx,*.mjs,*.cjs,*.mts,*.cts",
                "cpp" => "*.c,*.h,*.hpp,*.cc,*.cpp,*.cxx,*.hh,*.hxx",
                "csharp" => "*.cs,*.csx",
                "go" => "*.go",
                "python" => "*.py,*.pyi,*.pyw",
                _ => "*",
            };
            let options = options.mask(mask).map_err(|_| FAILED)?;
            let (mut paths, truncated, skipped) =
                worktree_search::definitions::working_candidates(&q.root, word, &options, cancel)
                    .map_err(|_| FAILED)?;
            // Open documents override disk even after all mentions were removed.
            // Only materialize a draft once a cross-file lookup is necessary.
            let mut budget = MAX_BYTES;
            for (path, text) in q.drafts.iter() {
                if cancel.cancelled() {
                    return Err(NONE);
                }
                if family(file_language(path)) != family(file_language(&q.path))
                    || paths.contains(path)
                    || !worktree_search::definitions::allows_draft(&q.root, path, cancel)
                        .map_err(|_| FAILED)?
                {
                    continue;
                }
                budget = budget.checked_sub(text.len()).ok_or(LIMITED)?;
                if text.to_string().contains(word) {
                    paths.push(path.clone())
                }
            }
            Ok((paths, truncated, skipped))
        }
    }
}

// A module name is a ranking hint only. It cannot disambiguate overloads.
fn preferred(path: &Path, imports: &[&str]) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    imports.iter().any(|line| {
        line.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|s| s == stem)
    })
}

pub fn resolve(q: Request, cancel: &Cancel) -> Result<Matches, &'static str> {
    resolve_open(q, cancel, &Drafts::default(), &[])
}

pub fn resolve_open(
    q: Request,
    cancel: &Cancel,
    open: &Drafts,
    tab_paths: &[PathBuf],
) -> Result<Matches, &'static str> {
    if cancel.cancelled() {
        return Err(NONE);
    }
    let lang = file_language(&q.path);
    let tree = parse(lang, &q.text).ok_or(NONE)?;
    let (node, word) = symbol(&tree, &q.text, q.offset).ok_or(NONE)?;
    // Both identifiers in `import { original as local }` refer to this
    // import. Resolve through its local binding even on the original name.
    let word = if family(lang) == "javascript"
        && let Some(spec) = node.parent().filter(|n| n.kind() == "import_specifier")
        && let Some(local) = spec.child_by_field_name("alias")
    {
        &q.text[local.byte_range()]
    } else {
        word
    };
    // A Java variable does not shadow a method with the same name.
    if lang == "java"
        && let Some(call) = node.parent()
        && call.kind() == "method_invocation"
        && call.child_by_field_name("name") == Some(node)
    {
        return java::resolve(&q, tree.root_node(), call, word, cancel);
    }
    let prefix = q.text[..node.start_byte()].trim_end();
    let member = prefix.ends_with('.') || prefix.ends_with("->");
    let qualifier = prefix.strip_suffix("::").map(|path| {
        path.trim_end()
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default()
    });
    let qualified = member || qualifier.is_some();
    if !qualified && shadowed(node, &q.text, word) {
        return Err(NONE);
    }
    if let Some(result) = usages::at_declaration(&q, &tree, node, word, open, tab_paths, cancel) {
        return result;
    }
    let java_type = lang == "java" && node.kind() == "type_identifier";
    if java_type
        && q.scope == Scope::Working
        && let Some(found) = java_types::resolve(&q, tree.root_node(), node, word, cancel)
    {
        return found;
    }
    if !qualified && family(lang) == "javascript" {
        let locals = javascript::local(node, &q.text, word, cancel)?;
        if !locals.is_empty() {
            let incomplete = locals.len() == MAX_TARGETS;
            let items = locals
                .into_iter()
                .map(|(d, id)| target(&q.path, &q.text, d, id, false))
                .collect();
            return resolved(items, incomplete, false);
        }
    }
    if q.scope == Scope::Working
        && lang == "go"
        && let Some(found) = packages::resolve(&q, node, word, cancel)
    {
        return found;
    }
    let alias = if qualified {
        None
    } else {
        imports::alias(node, &q.text, word, cancel)?
    };
    if !qualified && let Some(binding) = &alias {
        if family(lang) == "javascript"
            && (binding.module.starts_with("node:")
                || matches!(binding.module, "fs" | "fs/promises"))
        {
            let result = javascript::builtin(&q, binding, cancel);
            if matches!(result, Err(javascript::BUILTIN))
                && node
                    .parent()
                    .is_some_and(|p| p.kind() == "import_specifier")
            {
                return usages::from_import(&q, &tree, word, cancel);
            }
            return result;
        }
        if q.scope == Scope::Working
            && let Some(result) = direct::imported(&q, tree.root_node(), lang, binding, cancel)
        {
            return result;
        }
        if family(lang) == "javascript" && !binding.module.starts_with('.') {
            // A same-stem file in the workspace cannot prove that it is
            // the dependency behind a bare module specifier.
            return Err(NONE);
        }
    }
    let mut targets = vec![];
    // A locally declared function named like the source of an import is
    // unrelated to the binding at the call site.
    if alias.is_none() {
        scan(
            &tree,
            &q.path,
            &q.text,
            word,
            Some(node.start_byte()),
            &mut targets,
            cancel,
        );
    }
    let imports: Vec<_> = q
        .text
        .lines()
        .map(str::trim)
        .filter(|line| {
            (line.starts_with("import ")
                || line.starts_with("use ")
                || line.starts_with("from ")
                || line.starts_with("pub use "))
                && line.contains(word)
        })
        .take(16)
        .collect();
    if targets.iter().any(|target| !target.scoped) && !qualified && imports.is_empty() {
        return Ok(Matches {
            usages: false,
            open_files: false,
            choose: targets.len() != 1,
            incomplete: targets.len() == MAX_TARGETS,
            targets,
        });
    }
    let word = alias.as_ref().map_or(word, |binding| binding.name);
    let preferred_path = |path: &Path| match &alias {
        Some(binding) => binding.matches(&q.path, path),
        None => preferred(path, &imports),
    };
    let (mut paths, mut limited, skipped) = candidates(&q, word, cancel)?;
    let mut unreadable = skipped != 0;
    paths.retain(|path| *path != q.path && family(file_language(path)) == family(lang));
    paths.sort_unstable();
    paths.dedup();
    paths.sort_by_key(|path| (!preferred_path(path), path.parent() != q.path.parent()));
    limited |= paths.len() > MAX_FILES;
    let project = if q.scope == Scope::Working && !paths.is_empty() {
        Some(Project::new(&q.root).map_err(|_| FAILED)?)
    } else {
        None
    };
    let mut total = 0;
    for path in paths.into_iter().take(MAX_FILES) {
        if cancel.cancelled() {
            return Err(NONE);
        }
        let text =
            match &q.scope {
                Scope::Working => q.drafts.get(&path).map(ToString::to_string).or_else(|| {
                    match project.as_ref()?.read(&path, cancel).ok()? {
                        Content::Text(text) => Some(text),
                        _ => None,
                    }
                }),
                Scope::Revision(id) => snapshot(&q.root, id, &path, cancel),
                Scope::Buffer => None,
            };
        let Some(text) = text else {
            unreadable = true;
            continue;
        };
        total += text.len();
        if total > MAX_BYTES {
            limited = true;
            break;
        }
        let Some(other) = parse(file_language(&path), &text) else {
            unreadable = true;
            continue;
        };
        scan(&other, &path, &text, word, None, &mut targets, cancel);
        if targets.len() == MAX_TARGETS {
            limited = true;
            break;
        }
    }
    if targets.is_empty() {
        return Err(if unreadable {
            FAILED
        } else if limited {
            LIMITED
        } else {
            NONE
        });
    }
    let incomplete = limited || unreadable;
    Ok(Matches {
        usages: false,
        open_files: false,
        choose: incomplete
            || java_type
            || member
            || targets.len() != 1
            || targets[0].scoped
            || qualifier.is_some_and(|module| {
                targets[0].path.file_stem().and_then(|s| s.to_str()) != Some(module)
            })
            || ((alias.is_some() || !imports.is_empty()) && !preferred_path(&targets[0].path)),
        targets,
        incomplete,
    })
}
