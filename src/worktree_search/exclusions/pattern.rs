//! Rebased FilePatternPackageSet, PackageSetFactoryImpl and ScopeEditorPanel.
//! Only the project-file dialect is meaningful in a single Git worktree.
use super::*;

#[derive(Clone)]
pub struct Pattern(Expr);
#[derive(Clone)]
enum Expr {
    Empty,
    File {
        text: String,
        path: String,
        re: Regex,
    },
    Legacy {
        text: String,
        rules: Override,
        masks: Vec<String>,
    },
    Not(Box<Self>),
    Union(Vec<Self>),
    And(Vec<Self>),
}

// A partially covered subtree must remain traversable. In particular, the
// complement of a partial match is partial, not excluded.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Coverage {
    None,
    Partial,
    Full,
}
impl Coverage {
    fn from_bool(b: bool) -> Self {
        if b { Self::Full } else { Self::None }
    }
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Pattern {
    pub fn parse(root: &Path, text: &str) -> Result<Self, String> {
        if text.is_empty() {
            return Ok(Self(Expr::Empty));
        }
        if text.len() > 4096 || text.chars().any(char::is_control) {
            return Err("Scope pattern must fit on one line (4096 bytes)".into());
        }
        let mut parser = Parser {
            root,
            rest: text,
            full: text,
            terms: 0,
        };
        let expr = parser.expr(0, 0)?;
        if !parser.rest.is_empty() {
            return Err(parser.error());
        }
        Ok(Self(expr))
    }
    pub fn matches(&self, path: &Path) -> bool {
        self.0.coverage(&slash(path), false) == Coverage::Full
    }
    pub fn includes_dir(&self, path: &Path) -> bool {
        self.0.coverage(&slash(path), true) == Coverage::Full
    }
    pub fn may_include_dir(&self, path: &Path) -> bool {
        self.0.coverage(&slash(path), true) != Coverage::None
    }
    #[cfg(windows)]
    pub(in crate::worktree_search) fn prune_masks(&self, masks: &mut Vec<String>) {
        self.0.prune(masks)
    }
}

impl Expr {
    fn coverage(&self, name: &str, dir: bool) -> Coverage {
        use Coverage::*;
        match self {
            Self::Empty => None,
            Self::File { re, .. } if !dir => Coverage::from_bool(re.is_match(name)),
            Self::File { path, .. } => {
                if path == "*/" {
                    return Full;
                }
                if let Some(base) = path.strip_suffix("//*")
                    && !base.contains('*')
                    && Path::new(name).starts_with(base)
                {
                    return Full;
                }
                let prefix = path.split('*').next().unwrap_or("");
                if name.is_empty()
                    || prefix
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.starts_with('/'))
                {
                    return Partial;
                }
                if path.ends_with('*') && path.matches('*').count() == 1 && !path.contains("//") {
                    return None;
                }
                if path.contains('*') || path.contains("//") {
                    let fixed = prefix.split("//").next().unwrap_or("");
                    if name.starts_with(fixed) {
                        return Partial;
                    }
                }
                None
            }
            Self::Legacy { rules, .. } => {
                if Path::new(name)
                    .ancestors()
                    .filter(|p| !p.as_os_str().is_empty())
                    .any(|p| rules.matched(p, dir || p != Path::new(name)).is_ignore())
                {
                    None
                } else if dir {
                    Partial
                } else {
                    Full
                }
            }
            Self::Not(e) => match e.coverage(name, dir) {
                None => Full,
                Partial => Partial,
                Full => None,
            },
            Self::Union(es) => es
                .iter()
                .map(|e| e.coverage(name, dir))
                .max()
                .unwrap_or(None),
            Self::And(es) => es
                .iter()
                .map(|e| e.coverage(name, dir))
                .min()
                .unwrap_or(Full),
        }
    }

    #[cfg(windows)]
    fn prune(&self, masks: &mut Vec<String>) {
        match self {
            Self::Legacy { masks: legacy, .. } => masks.extend_from_slice(&legacy[2..]),
            Self::And(es) => es.iter().for_each(|e| e.prune(masks)),
            Self::Not(e) => {
                if let Self::File { path, .. } = &**e
                    && let Some(base) = path.strip_suffix("//*")
                    && !base.contains(['*', '?', '[', '{', '}'])
                {
                    masks.push(format!("!/{base}/"));
                }
            }
            _ => (),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::File { text, .. } | Self::Legacy { text, .. } => text.clone(),
            Self::Not(e) => {
                if matches!(**e, Self::Union(_) | Self::And(_)) {
                    format!("!({})", e.text())
                } else {
                    format!("!{}", e.text())
                }
            }
            Self::Union(es) => es.iter().map(Self::text).collect::<Vec<_>>().join("||"),
            Self::And(es) => es
                .iter()
                .map(|e| {
                    if matches!(e, Self::Union(_)) {
                        format!("({})", e.text())
                    } else {
                        e.text()
                    }
                })
                .collect::<Vec<_>>()
                .join("&&"),
        }
    }
    fn group(mut es: Vec<Self>, union: bool) -> Self {
        match es.len() {
            0 => Self::Empty,
            1 => es.pop().unwrap(),
            _ if union => Self::Union(es),
            _ => Self::And(es),
        }
    }
    fn simplify(self, added: &str, include: bool, append: &mut bool) -> Self {
        let union = matches!(self, Self::Union(_));
        match self {
            Self::Union(es) | Self::And(es) => {
                let es = es
                    .into_iter()
                    .map(|e| e.simplify(added, include, append))
                    .filter(|e| !matches!(e, Self::Empty))
                    .collect();
                Self::group(es, union)
            }
            Self::Not(e) if e.text() == added => {
                *append &= !include;
                Self::Empty
            }
            Self::File { ref text, .. } if text == added => {
                *append &= include;
                Self::Empty
            }
            _ => self,
        }
    }
}

pub fn edit(
    root: &Path,
    text: &str,
    path: &Path,
    dir: bool,
    include: bool,
    recursive: bool,
) -> Result<String, String> {
    let current = Pattern::parse(root, text)?;
    let path = slash(path);
    if path.contains(['!', '*', '|', '&', '(', ')']) {
        return Err("Unsupported scope path".into());
    }
    let added = if dir {
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        let qualifier = if name.is_empty() || name.contains([']', '[']) {
            String::new()
        } else {
            format!("[{name}]")
        };
        let body = if path.is_empty() {
            if recursive { "*/" } else { "*" }.to_string()
        } else {
            format!("{path}{}", if recursive { "//*" } else { "/*" })
        };
        format!("file{qualifier}:{body}")
    } else {
        format!("file:{path}")
    };
    let mut append = true;
    let result = current.0.simplify(&added, include, &mut append);
    let output = if append {
        let next = Pattern::parse(root, &added)?.0;
        let next = if include {
            next
        } else {
            Expr::Not(Box::new(next))
        };
        if matches!(result, Expr::Empty) {
            next
        } else {
            Expr::group(vec![result, next], include)
        }
    } else {
        result
    };
    let updated = output.text();
    Pattern::parse(root, &updated)?;
    Ok(updated)
}

struct Parser<'a> {
    root: &'a Path,
    full: &'a str,
    rest: &'a str,
    terms: usize,
}
impl Parser<'_> {
    fn error(&self) -> String {
        let offset = self.full[..self.full.len() - self.rest.len()]
            .encode_utf16()
            .count()
            + 1;
        format!("Unknown scope type at position {offset}")
    }
    fn eat(&mut self, token: &str) -> bool {
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }
    fn expr(&mut self, level: u8, depth: usize) -> Result<Expr, String> {
        if depth > 20 || self.terms >= 128 {
            return Err("Scope pattern is too complex".into());
        }
        if level < 2 {
            let token = if level == 0 { "||" } else { "&&" };
            let mut es = vec![self.expr(level + 1, depth)?];
            while self.eat(token) {
                es.push(self.expr(level + 1, depth)?)
            }
            return Ok(Expr::group(es, level == 0));
        }
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.expr(level, depth + 1)?)));
        }
        if self.eat("(") {
            let expr = self.expr(0, depth + 1)?;
            if !self.eat(")") {
                return Err(self.error());
            }
            return Ok(expr);
        }
        self.terms += 1;
        let start = self.rest;
        if self.eat("glob:") {
            let end = ["&&", "||", ")"]
                .iter()
                .filter_map(|t| self.rest.find(t))
                .min()
                .unwrap_or(self.rest.len());
            let (masks, tail) = self.rest.split_at(end);
            let masks = legacy_globs(masks);
            validate_line(&masks)?;
            let (rules, masks) = patterns(Path::new(""), &masks, "")?;
            self.rest = tail;
            return Ok(Expr::Legacy {
                text: start[..start.len() - tail.len()].to_owned(),
                rules,
                masks,
            });
        }
        if !self.eat("file") {
            return Err(self.error());
        }
        if self.eat("[") {
            let end = self.rest.find(']').ok_or_else(|| self.error())?;
            let module = &self.rest[..end];
            if module.is_empty()
                || module.contains(['/', '\\'])
                || (module != "*"
                    && identity(&self.root.with_file_name(module)) != identity(self.root))
            {
                return Err("Unknown project in scope".into());
            }
            self.rest = &self.rest[end + 1..];
        }
        if !self.eat(":") {
            return Err(self.error());
        }
        let end = self
            .rest
            .find(['&', '|', '(', ')', '!', ':', '\\'])
            .unwrap_or(self.rest.len());
        let (path, tail) = self.rest.split_at(end);
        if path.is_empty()
            || path.starts_with('/')
            || path.split('/').any(|c| c == "." || c == "..")
        {
            return Err(self.error());
        }
        self.rest = tail;
        let text = start[..start.len() - tail.len()].to_owned();
        let mut regex = String::from("^");
        let mut cs = path.chars().peekable();
        while let Some(c) = cs.next() {
            match c {
                '/' if cs.next_if_eq(&'/').is_some() => regex.push_str("/(?:.*/)?"),
                '/' if cs.peek().is_none() => (),
                '*' if cs.next_if_eq(&'*').is_some() || cs.peek().is_none() => {
                    regex.push_str("[^/]*")
                }
                '*' => regex.push_str(".*"),
                _ => regex.push_str(&regex::escape(&c.to_string())),
            }
        }
        regex.push('$');
        let re = RegexBuilder::new(&regex)
            .size_limit(256 * 1024)
            .dfa_size_limit(32 * 1024)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Expr::File {
            text,
            path: path.to_owned(),
            re,
        })
    }
}
