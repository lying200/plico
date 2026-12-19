//! Streaming counterpart of Rebased's GotoFileItemProvider. See docs/REBASED-REFERENCE.md.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap, ops::Range};

pub const NAME_LIMIT: usize = 200;
const MATCH_BUDGET: usize = 8192;
#[derive(Debug)]
pub struct FileMatch {
    pub path: PathBuf,
    pub highlights: Vec<Range<usize>>,
    pub parent_highlights: Vec<Range<usize>>,
}

// Lower ranks win. Never retain every name just to break ties.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Ranked {
    degree: Reverse<i32>,
    split: usize,
    name_degree: Reverse<i32>,
    stem: String,
    proximity: u8,
    depth: usize,
    path: PathBuf,
}

pub(super) struct Matcher {
    pub(super) project: String,
    parent: Vec<char>,
    name: Vec<char>,
    pattern: String,
    line: Option<usize>,
    pub(super) active: Option<PathBuf>,
    best: BinaryHeap<Ranked>,
    truncated: bool,
}

fn location(query: &str) -> (&str, Option<usize>) {
    let Some((pattern, suffix)) = query.split_once(':') else {
        return (query, None);
    };
    let (line, column) = suffix.split_once(':').unwrap_or((suffix, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(line.trim()) || !digits(column.trim()) {
        return (query, None);
    }
    let index = line
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .map(|n| (n - 1) as usize);
    (pattern, index)
}

impl Matcher {
    pub(super) fn new(query: &str) -> Option<Self> {
        let (pattern, line) = location(query.trim());
        let normalized = pattern.trim().replace('\\', "/");
        let pattern = normalized.trim_start_matches("./").trim_matches('/');
        let split = pattern.rfind('/').map_or(0, |i| i + 1);
        if pattern.is_empty() || pattern.contains("//") {
            return None;
        }
        Some(Self {
            project: String::new(),
            parent: pattern[..split].replace('/', "*/*").chars().collect(),
            name: pattern[split..].chars().collect(),
            pattern: pattern.to_owned(),
            line,
            active: None,
            best: BinaryHeap::new(),
            truncated: false,
        })
    }

    // NameGrouper starts at the longest possible suffix, moving unmatched
    // characters into the directory matcher (e.g. "srcQD" → src/QuickDemo).
    fn rank(&self, path: &Path) -> Option<Ranked> {
        let name = path.file_name()?.to_str()?;
        let mut chars = name.chars().rev();
        let first = self
            .name
            .iter()
            .rposition(|&c| c.is_alphanumeric() && !chars.any(|n| humps::equal(c, n)))
            .map_or(0, |i| i + 1);
        if first == self.name.len() {
            return None;
        }
        let value: Vec<_> = name.chars().collect();
        let mut budget = MATCH_BUDGET;
        let (split, name_degree) = (first..self.name.len()).find_map(|split| {
            let suffix = &self.name[split..];
            let found = humps::find(&value, suffix, split != 0, &mut budget)?;
            let mut score = found.degree;
            if split == 0
                && suffix[0] != '*'
                && found.fragments.first().is_some_and(|r| r.start == 0)
            {
                score += 10000;
            }
            Some((split, score))
        })?;
        let mut degree = name_degree;
        if split != 0 || !self.parent.is_empty() {
            // DirectoryPathMatcher filters short suffixes on their first character.
            if self.name.len() - split <= 3 && self.name[split] == ' ' && !name.contains(' ') {
                return None;
            }
            degree = self.directory_score(path, split, &mut budget)?;
            if path.to_str()?.replace('\\', "/").ends_with(&self.pattern) {
                degree += 15000;
            }
        }
        let proximity = match &self.active {
            Some(active) if active == path => 0,
            Some(active) if active.parent() == path.parent() => 1,
            _ => 2,
        };
        Some(Ranked {
            degree: Reverse(degree),
            name_degree: Reverse(name_degree),
            stem: path.file_stem()?.to_str()?.to_lowercase(),
            proximity,
            depth: path.components().count(),
            path: path.to_owned(),
            split,
        })
    }

    fn directory_score(&self, path: &Path, split: usize, budget: &mut usize) -> Option<i32> {
        let mut qualifier = self.parent.clone();
        qualifier.extend_from_slice(&self.name[..split]);
        let mut dir: Vec<_> = self.project.chars().collect();
        let parent = path.parent()?.to_str()?;
        if !parent.is_empty() {
            if !dir.is_empty() {
                dir.push('/');
            }
            dir.extend(parent.replace('\\', "/").chars());
        }
        if dir.is_empty() {
            return None;
        }
        dir.push('/');
        let matched = humps::find(&dir, &qualifier, false, budget)?;
        Some(matched.degree - (dir.len() - matched.end()) as i32)
    }

    pub(super) fn consider(&mut self, path: &Path) {
        if let Some(item) = self.rank(path) {
            self.best.push(item);
            if self.best.len() > NAME_LIMIT {
                self.best.pop();
                self.truncated = true;
            }
        }
    }
    pub(super) fn finish(self, skipped: usize) -> Results {
        let files = self
            .best
            .into_sorted_vec()
            .into_iter()
            .map(|item| {
                let name = item.path.file_name().unwrap().to_str().unwrap();
                let value: Vec<_> = name.chars().collect();
                let mut budget = MATCH_BUDGET;
                let found = humps::find(
                    &value,
                    &self.name[item.split..],
                    item.split != 0,
                    &mut budget,
                )
                .unwrap();
                let highlights = byte_ranges(found, name);
                let parent_highlights = if item.split > 0 || !self.parent.is_empty() {
                    // GotoFileModel renders just the visible parent, without the final slash.
                    let dir = item.path.parent().unwrap().to_str().unwrap();
                    let value: Vec<_> = dir.replace('\\', "/").chars().collect();
                    let mut qualifier = self.parent.clone();
                    qualifier.extend_from_slice(&self.name[..item.split]);
                    let pattern = qualifier
                        .strip_suffix(&['*', '/', '*'])
                        .unwrap_or(&qualifier);
                    humps::find(&value, pattern, false, &mut budget)
                        .map(|found| byte_ranges(found, dir))
                        .unwrap_or_default()
                } else {
                    vec![]
                };
                FileMatch {
                    path: item.path,
                    highlights,
                    parent_highlights,
                }
            })
            .collect();
        Results {
            files,
            line: self.line,
            skipped,
            truncated: self.truncated,
            ..Default::default()
        }
    }
}

fn byte_ranges(found: humps::Found, value: &str) -> Vec<Range<usize>> {
    let offsets: Vec<_> = value
        .char_indices()
        .map(|(i, _)| i)
        .chain([value.len()])
        .collect();
    found
        .fragments
        .into_iter()
        .map(|r| offsets[r.start]..offsets[r.end])
        .collect()
}
