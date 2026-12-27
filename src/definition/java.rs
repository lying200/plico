//! A method name alone cannot identify a Java receiver. Look in the enclosing
//! types or a specific source file, never in unrelated classes across the repo.
use super::java_types::import;
use super::packages::{java_package, named};
use super::*;

pub(super) const PLATFORM: &str = "Java platform type: no local declaration found";
type Lookup = Result<Matches, &'static str>;

fn token(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|c| c.kind() == kind)
}

fn ancestors(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(node.parent(), |n| n.parent())
}

fn body_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "class_body" | "interface_body" | "enum_body_declarations"
    )
}

fn type_name<'t>(mut ty: Node<'_>, text: &'t str) -> Option<&'t str> {
    if ty.kind() == "generic_type" {
        ty = ty.named_child(0)?;
    }
    matches!(ty.kind(), "type_identifier" | "scoped_type_identifier")
        .then(|| &text[ty.byte_range()])
}

fn base_name<'t>(owner: Node<'_>, text: &'t str) -> Option<&'t str> {
    let ty = match owner.kind() {
        "object_creation_expression" => owner.child_by_field_name("type")?,
        _ => owner.child_by_field_name("superclass")?.named_child(0)?,
    };
    type_name(ty, text)
}

// Ignore receiver parameters, annotations and comments. Varargs can match
// zero or more trailing arguments. Do not guess the types of expressions.
fn accepts(method: Node<'_>, argc: usize) -> bool {
    let Some(params) = method.child_by_field_name("parameters") else {
        return false;
    };
    let mut fixed = 0;
    for param in params.named_children(&mut params.walk()) {
        match param.kind() {
            "formal_parameter" => fixed += 1,
            "spread_parameter" => return argc >= fixed,
            _ => {}
        }
    }
    fixed == argc
}

pub(super) fn signature(method: Node<'_>, text: &str, name: Node<'_>) -> String {
    let mut result = String::new();
    if let Some(owner) = ancestors(method)
        .find(|n| n.kind().ends_with("_declaration") || n.kind() == "object_creation_expression")
        && let Some(id) = owner
            .child_by_field_name("name")
            .or_else(|| owner.child_by_field_name("type"))
    {
        result.push_str(&text[id.byte_range()]);
        result.push('.');
    }
    result.push_str(&text[name.byte_range()]);
    result.push('(');
    if let Some(params) = method.child_by_field_name("parameters") {
        for param in params.named_children(&mut params.walk()) {
            let ty = match param.kind() {
                "formal_parameter" => param.child_by_field_name("type"),
                "spread_parameter" => param
                    .named_children(&mut param.walk())
                    .find(|n| !matches!(n.kind(), "modifiers" | "line_comment" | "block_comment")),
                _ => continue,
            };
            if !result.ends_with('(') {
                result.push_str(", ");
            }
            if let Some(ty) = ty {
                result.push_str(&text[ty.byte_range()]);
            }
            if let Some(dim) = param.child_by_field_name("dimensions") {
                result.push_str(&text[dim.byte_range()]);
            }
            if param.kind() == "spread_parameter" {
                result.push_str("...");
            }
        }
    }
    result.push(')');
    result
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(115)
        .collect()
}

struct Call<'a> {
    q: &'a Request,
    root: Node<'a>,
    site: Node<'a>,
    word: &'a str,
    argc: usize,
    cancel: &'a Cancel,
}

impl Call<'_> {
    fn methods(
        &self,
        path: &Path,
        text: &str,
        body: Node<'_>,
        static_only: bool,
        uncertain: bool,
    ) -> Lookup {
        let mut hits = self.declared_methods(path, text, body, static_only, uncertain)?;
        // Arity alone cannot disambiguate inherited overloads. Include a
        // visible base from this source, but don't walk a dependency graph.
        let owner = body.parent().ok_or(NONE)?;
        if self.argc == 0
            || !(base_name(owner, text).is_some()
                || owner.child_by_field_name("interfaces").is_some()
                || token(owner, "extends_interfaces"))
        {
            return Ok(hits);
        }
        hits.choose = true;
        if let Some(ty) = base_name(owner, text)
            && let Some(base) = java_types::local(owner, text, ty)?
            && let Some(parent_body) = base.child_by_field_name("body")
            && parent_body != body
            && let Ok(parent) = self.declared_methods(path, text, parent_body, static_only, true)
        {
            hits.incomplete |=
                parent.incomplete || parent.targets.len() + hits.targets.len() > MAX_TARGETS;
            hits.targets.extend(parent.targets);
            hits.targets.truncate(MAX_TARGETS);
        }
        Ok(hits)
    }

    fn declared_methods(
        &self,
        path: &Path,
        text: &str,
        body: Node<'_>,
        static_only: bool,
        uncertain: bool,
    ) -> Lookup {
        let external = path != self.q.path;
        let unit = ancestors(body).last().ok_or(NONE)?;
        let same_package =
            !external || java_package(unit, text) == java_package(self.root, &self.q.text);
        let same_nest = !external
            && ancestors(body).any(|n| {
                n.parent() == Some(self.root) && n.byte_range().contains(&self.site.start_byte())
            });
        let interface = body.kind() == "interface_body";
        let mut targets = vec![];
        for method in body.named_children(&mut body.walk()) {
            if self.cancel.cancelled() {
                return Err(NONE);
            }
            if method.kind() != "method_declaration"
                || !named(method, text, self.word)
                || !accepts(method, self.argc)
            {
                continue;
            }
            let mods = method
                .named_children(&mut method.walk())
                .find(|n| n.kind() == "modifiers");
            let has = |kind| mods.is_some_and(|n| token(n, kind));
            if (static_only && !has("static"))
                || (!same_nest && has("private"))
                || (!same_package && !interface && !has("public"))
            {
                continue;
            }
            let name = method.child_by_field_name("name").ok_or(NONE)?;
            targets.push(target(path, text, method, name, false));
            if targets.len() == MAX_TARGETS {
                break;
            }
        }
        let incomplete = self.root.has_error() || unit.has_error() || targets.len() == MAX_TARGETS;
        resolved(targets, incomplete, uncertain)
    }

    fn source(&self, owner: &str, static_only: bool, uncertain: bool) -> Lookup {
        if owner.starts_with("java.") {
            return Err(PLATFORM);
        }
        let (package, class) = owner.rsplit_once('.').unwrap_or(("", owner));
        let paths = java_types::paths(self.q, self.root, owner).ok_or(NONE)?;
        let mut targets = Vec::new();
        let mut types = 0;
        let mut choose = uncertain;
        let mut incomplete = false;
        for path in paths {
            if self.cancel.cancelled() {
                return Err(NONE);
            }
            let text = match &self.q.scope {
                Scope::Working => {
                    let project = Project::new(&self.q.root).map_err(|_| FAILED)?;
                    read_candidate(self.q, &project, &path, self.cancel)?
                }
                Scope::Revision(id) => snapshot(&self.q.root, id, &path, self.cancel),
                Scope::Buffer => None,
            };
            let Some(text) = text else { continue };
            let tree = parse("java", &text).ok_or(FAILED)?;
            let unit = tree.root_node();
            if java_package(unit, &text).unwrap_or("") != package {
                return Err(NONE);
            }
            let ty = unit
                .named_children(&mut unit.walk())
                .find(|n| named(*n, &text, class))
                .ok_or(NONE)?;
            let body = ty.child_by_field_name("body").ok_or(NONE)?;
            // A test source can shadow a production source with the same
            // qualified type, even if only one declares this overload.
            types += 1;
            choose |= ty.child_by_field_name("superclass").is_some();
            match self.methods(&path, &text, body, static_only, false) {
                Ok(found) => {
                    incomplete |= found.incomplete;
                    targets.extend(found.targets);
                }
                Err(NONE) => {}
                Err(error) => return Err(error),
            }
        }
        incomplete |= targets.len() > MAX_TARGETS;
        targets.truncate(MAX_TARGETS);
        resolved(targets, incomplete, choose || types > 1)
    }

    fn owner(&self, at: Node<'_>, ty: &str, static_only: bool) -> Lookup {
        if ty.contains('.') {
            return self.source(ty, static_only, false);
        }
        // Resolve the type where it is written. A class declared between
        // a variable and its use must not change that variable's type.
        if let Some(item) = java_types::local(at, &self.q.text, ty)? {
            let body = item.child_by_field_name("body").ok_or(NONE)?;
            return self.methods(&self.q.path, &self.q.text, body, static_only, false);
        }
        if let Some(owner) = import(self.root, &self.q.text, ty, false)? {
            return self.source(owner, static_only, false);
        }
        if let Some(package) = java_package(self.root, &self.q.text) {
            self.source(&format!("{package}.{ty}"), static_only, true)
        } else {
            self.source(ty, static_only, true)
        }
    }

    fn receiver(&self, obj: Node<'_>) -> Lookup {
        let text = &self.q.text;
        if obj.kind() == "object_creation_expression" {
            if let Some(body) = obj.named_children(&mut obj.walk()).find(|n| body_node(*n)) {
                match self.methods(&self.q.path, text, body, false, false) {
                    Err(NONE) => {}
                    result => return result,
                }
            }
            return self.owner(obj, base_name(obj, text).ok_or(NONE)?, false);
        }
        if obj.kind() == "super" {
            let owner = ancestors(obj)
                .find(|n| body_node(*n))
                .and_then(|n| n.parent())
                .ok_or(NONE)?;
            return self.owner(owner, base_name(owner, text).ok_or(NONE)?, false);
        }
        let field = match obj.kind() {
            "identifier" => obj,
            "field_access"
                if obj
                    .child_by_field_name("object")
                    .is_some_and(|n| n.kind() == "this") =>
            {
                obj.child_by_field_name("field").ok_or(NONE)?
            }
            _ => return Err(NONE),
        };
        let name = &text[field.byte_range()];
        for scope in ancestors(obj) {
            if field != obj && !body_node(scope) {
                continue;
            }
            if scope.kind() == "enhanced_for_statement"
                && named(scope, text, name)
                && scope
                    .child_by_field_name("body")
                    .is_some_and(|b| b.byte_range().contains(&obj.start_byte()))
            {
                let ty =
                    type_name(scope.child_by_field_name("type").ok_or(NONE)?, text).ok_or(NONE)?;
                return self.owner(scope, ty, false);
            }
            if scope.kind() == "lambda_expression"
                && let Some(args) = scope.child_by_field_name("parameters")
                && (&text[args.byte_range()] == name
                    || args
                        .named_children(&mut args.walk())
                        .any(|n| &text[n.byte_range()] == name))
            {
                return Err(NONE);
            }
            if let Some(params) = scope.child_by_field_name("parameters")
                && let Some(param) = params
                    .named_children(&mut params.walk())
                    .find(|n| named(*n, text, name))
            {
                let ty =
                    type_name(param.child_by_field_name("type").ok_or(NONE)?, text).ok_or(NONE)?;
                return self.owner(param, ty, false);
            }
            if matches!(scope.kind(), "block" | "for_statement") || body_node(scope) {
                for item in scope.named_children(&mut scope.walk()) {
                    if !body_node(scope) && item.start_byte() >= obj.start_byte() {
                        break;
                    }
                    if matches!(
                        item.kind(),
                        "local_variable_declaration" | "field_declaration"
                    ) && item
                        .named_children(&mut item.walk())
                        .any(|n| n.kind() == "variable_declarator" && named(n, text, name))
                    {
                        let ty = type_name(item.child_by_field_name("type").ok_or(NONE)?, text)
                            .ok_or(NONE)?;
                        return self.owner(item, ty, false);
                    }
                }
            }
        }
        if field == obj && name.starts_with(char::is_uppercase) {
            return self.owner(obj, name, true);
        }
        Err(NONE)
    }

    fn lookup(&self) -> Lookup {
        let obj = self.site.child_by_field_name("object");
        if let Some(receiver) = obj
            && receiver.kind() != "this"
        {
            return self.receiver(receiver);
        }
        let mut inherited = false;
        let mut platform = false;
        for body in ancestors(self.site).filter(|n| body_node(*n)) {
            match self.methods(&self.q.path, &self.q.text, body, false, inherited) {
                Err(NONE) => {}
                result => return result,
            }
            let owner = body.parent().ok_or(NONE)?;
            if let Some(ty) = base_name(owner, &self.q.text) {
                match self.owner(owner, ty, false) {
                    Err(PLATFORM) => platform = true,
                    Err(NONE) => {}
                    result => return result,
                }
                inherited = true;
            }
            inherited |= owner.child_by_field_name("interfaces").is_some();
            if obj.is_some() {
                break;
            }
        }
        if obj.is_none()
            && let Some(owner) = import(self.root, &self.q.text, self.word, true)?
        {
            return self.source(owner, true, inherited);
        }
        Err(if platform { PLATFORM } else { NONE })
    }
}

pub(super) fn resolve(
    q: &Request,
    root: Node<'_>,
    site: Node<'_>,
    word: &str,
    cancel: &Cancel,
) -> Lookup {
    let args = site.child_by_field_name("arguments").ok_or(NONE)?;
    let argc = args
        .named_children(&mut args.walk())
        .filter(|arg| !matches!(arg.kind(), "line_comment" | "block_comment"))
        .count();
    Call {
        q,
        root,
        site,
        word,
        argc,
        cancel,
    }
    .lookup()
}
