use super::*;

pub const INVALID_MASK: &str = "Enter file masks separated by commas";
pub const INVALID_DIRECTORY: &str = "Enter a directory in this project";
pub const INVALID_REGEX: &str = "Invalid or unsupported regular expression";

#[derive(Clone, Default)]
pub struct Options {
    include: Option<Regex>,
    reject: Option<Regex>,
    directory: Option<PathBuf>,
    direct: bool,
    pub(super) definitions: bool,
    pub case_sensitive: bool,
    pub words: bool,
    pub regex: bool,
}

impl Options {
    pub fn mask(mut self, mask: &str) -> Result<Self, String> {
        validate_line(mask)?;
        if mask.contains(';') || mask.split(',').all(|s| s.trim().is_empty()) {
            return Err(INVALID_MASK.into());
        }
        // FindInProjectUtil.createFileMaskCondition: filenames, not relative paths.
        let mut include = vec![];
        let mut reject = vec![];
        for part in mask.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (target, glob) = if let Some(s) = part.strip_prefix('!') {
                (&mut reject, s)
            } else {
                (&mut include, part)
            };
            let pattern = regex::escape(&glob.to_ascii_lowercase())
                .replace(r"\*", ".*")
                .replace(r"\?", ".");
            target.push(pattern);
        }
        let compile = |patterns: Vec<String>| {
            (!patterns.is_empty())
                .then(|| Regex::new(&format!(r"\A(?:{})\z", patterns.join("|"))))
                .transpose()
                .map_err(|_| INVALID_MASK.to_string())
        };
        self.include = compile(include)?;
        self.reject = compile(reject)?;
        Ok(self)
    }
    pub fn directory(mut self, root: &Path, value: &str, recursive: bool) -> Result<Self, String> {
        if value.is_empty() || value.len() > 4096 {
            return Err(INVALID_DIRECTORY.into());
        }
        let path = Path::new(value);
        let path = path.strip_prefix(root).unwrap_or(path);
        if path.components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        }) {
            return Err(INVALID_DIRECTORY.into());
        }
        self.directory = Some(
            path.components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s),
                    _ => None,
                })
                .collect(),
        );
        self.direct = !recursive;
        Ok(self)
    }
    #[cfg(windows)]
    pub(super) fn filtered(&self) -> bool {
        self.directory.is_some() || self.include.is_some() || self.reject.is_some()
    }
    pub(super) fn accepts(&self, path: &Path) -> bool {
        if let Some(dir) = &self.directory
            && (!path.starts_with(dir) || self.direct && path.parent() != Some(dir))
        {
            return false;
        }
        if self.include.is_none() && self.reject.is_none() {
            return true;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        self.include.as_ref().is_none_or(|p| p.is_match(&name))
            && !self.reject.as_ref().is_some_and(|p| p.is_match(&name))
    }
    pub(super) fn descend(&self, path: &Path) -> bool {
        self.directory
            .as_ref()
            .is_none_or(|dir| dir.starts_with(path) || !self.direct && path.starts_with(dir))
    }
    pub(super) fn expression(&self, query: &str) -> Result<Regex, String> {
        let mut pattern = if self.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        if self.words {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .size_limit(1024 * 1024)
            .build()
            .map_err(|_| INVALID_REGEX.to_string())?;
        if regex.is_match("") {
            return Err(INVALID_REGEX.into());
        }
        Ok(regex)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mask_matches_basename_before_open() {
        let o = Options::default()
            .mask(" *.TXT, *.rs, !Item?.txt, !abc* ")
            .unwrap();
        for f in ["src/Item7.txt", "src/ABC.rs", "test/a.js"] {
            assert!(!o.accepts(Path::new(f)));
        }
        for f in ["Item7.txt/foo.TXT", "abc/src/中文 目录.rs", "Item12.txt"] {
            assert!(o.accepts(Path::new(f)));
        }
        assert!(
            Options::default()
                .mask("!*.map")
                .unwrap()
                .accepts(Path::new("Demo.txt"))
        );
        assert!(Options::default().mask("*.txt;*.rs").is_err());
        assert!(Options::default().mask(" ").is_err());
    }
    #[test]
    fn directory_limits_and_match_options() {
        let root = Path::new("project");
        let mut o = Options::default().directory(root, "src", false).unwrap();
        assert!(o.descend(Path::new("src")) && !o.descend(Path::new("src/nested")));
        assert!(o.accepts(Path::new("src/x")) && !o.accepts(Path::new("src/nested/x")));
        assert!(o.clone().directory(root, "../escape", true).is_err());
        o.case_sensitive = true;
        o.words = true;
        let p = o.expression("Foo").unwrap();
        assert!(p.is_match("Foo x") && !p.is_match("foo") && !p.is_match("Foo1"));
        o.regex = true;
        assert!(o.expression("Foo[12]").unwrap().is_match("Foo1"));
        assert!(o.expression("[").is_err());
    }
}
