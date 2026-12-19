//! Bounded word-fragment matching following IntelliJ's MinusculeMatcher rules.
//! Operate on characters, converting only final result fragments to byte offsets.
use std::ops::Range;

pub(super) fn equal(a: char, b: char) -> bool {
    a.eq_ignore_ascii_case(&b) || (!a.is_ascii() && a.to_lowercase().eq(b.to_lowercase()))
}

fn word(value: &[char], i: usize) -> bool {
    let c = value[i];
    i == 0
        || !value[i - 1].is_alphanumeric()
        || c.is_numeric()
        || matches!(c,'\u{3400}'..='\u{9fff}'|'\u{20000}'..='\u{323af}')
        || (c.is_uppercase()
            && (!value[i - 1].is_uppercase() || value.get(i + 1).is_some_and(|n| n.is_lowercase())))
}
fn wildcard(c: char) -> bool {
    matches!(c, '*' | ' ')
}

pub(super) struct Found {
    pub(super) degree: i32,
    pub(super) fragments: Vec<Range<usize>>,
}
impl Found {
    pub(super) fn end(&self) -> usize {
        self.fragments.last().map_or(0, |r| r.end)
    }
}

pub(super) fn find(
    value: &[char],
    pattern: &[char],
    boundary: bool,
    budget: &mut usize,
) -> Option<Found> {
    if *budget == 0 {
        return None;
    }
    let mut search = Search {
        value,
        pattern,
        dots: pattern.contains(&'.'),
        mixed: pattern.iter().any(|c| c.is_lowercase())
            && pattern
                .windows(2)
                .any(|p| !wildcard(p[0]) && p[1].is_uppercase()),
        fragments: vec![],
        budget,
    };
    if pattern.len() > 100 {
        // Long patterns use a literal substring rather than recursive matching.
        let simple: Vec<_> = pattern.iter().copied().filter(|&c| !wildcard(c)).collect();
        if !simple.is_empty() {
            let i = value
                .windows(simple.len())
                .position(|w| w.iter().zip(&simple).all(|(&a, &b)| equal(a, b)))?;
            search.fragments.push(i..i + simple.len());
        }
    } else if !search.extend(0, 0, !boundary) {
        return None;
    }
    Some(Found {
        degree: search.score(),
        fragments: search.fragments,
    })
}

struct Search<'a> {
    value: &'a [char],
    pattern: &'a [char],
    dots: bool,
    mixed: bool,
    fragments: Vec<Range<usize>>,
    budget: &'a mut usize,
}
impl Search<'_> {
    fn extend(&mut self, mut p: usize, from: usize, mut anywhere: bool) -> bool {
        let pat = self.pattern;
        let name = self.value;
        let mut start = from;
        while p < pat.len() && wildcard(pat[p]) {
            anywhere = pat[p] == '*';
            p += 1;
        }
        if p == pat.len() {
            return true;
        }
        let needle = pat[p];
        if !anywhere
            && p != 0
            && self.mixed
            && needle.is_lowercase()
            && pat[p - 1].is_alphanumeric()
        {
            return false;
        }
        if p > 0 && !wildcard(pat[p - 1]) {
            start += 1
        }
        for i in start..name.len() {
            if *self.budget == 0 {
                return false;
            }
            *self.budget -= 1;
            if self.dots
                && p > 0
                && pat[p - 1] != '.'
                && !wildcard(pat[p - 1])
                && i > from
                && name[i - 1] == '.'
            {
                break;
            }
            if !equal(name[i], needle) {
                continue;
            }
            let middle = needle.is_alphanumeric() && !word(name, i);
            if middle
                && (!anywhere || self.mixed && needle.is_uppercase() && !name[i].is_uppercase())
            {
                continue;
            }
            let mut n = 1;
            while i + n < name.len() && p + n < pat.len() && equal(name[i + n], pat[p + n]) {
                n += 1
            }
            if i + n < name.len()
                && p + n < pat.len()
                && name[i + n].is_numeric()
                && pat[p + n].is_numeric()
                && pat[p + n - 1].is_numeric()
            {
                continue;
            }
            let min = if middle { 3 } else { 1 };
            // Try a later capital before settling for "Cu" in CurrentUser for CU.
            for len in (min..n)
                .filter(|&j| pat[p + j].is_uppercase() && name[i + j] != pat[p + j])
                .chain((1..=n).rev())
            {
                if len < min && p + len < pat.len() && !wildcard(pat[p + len]) {
                    continue;
                }
                self.fragments.push(i..i + len);
                if self.extend(p + len, i + len, false) {
                    return true;
                }
                self.fragments.pop();
                if *self.budget == 0 {
                    return false;
                }
            }
        }
        false
    }

    fn score(&self) -> i32 {
        let Some(first) = self.fragments.first() else {
            return 0;
        };
        let name = self.value;
        let start = first.start;
        let mut score = 2 - self.fragments.len() as i32;
        if start == 0 || word(name, start) && !word(name, start - 1) {
            score += 1000
        }
        score +=
            i32::from(start == 0) + i32::from(self.fragments.last().unwrap().end == name.len());
        let mut pattern = self.pattern.iter();
        let mut end = start;
        for range in &self.fragments {
            for i in end..range.start {
                if word(name, i) || !name[i].is_alphanumeric() {
                    score -= 10;
                }
            }
            for i in range.clone() {
                let c = name[i];
                let Some(&p) = pattern.find(|&&p| equal(c, p)) else {
                    break;
                };
                let hump = word(name, i) || !c.is_alphanumeric();
                score += match () {
                    _ if i == range.start && i != start && hump && p.is_lowercase() => -10,
                    _ if c == p && p.is_uppercase() => 50,
                    _ if c == p && hump => 1,
                    _ if hump => -1,
                    _ => 0,
                };
            }
            end = range.end;
        }
        score
    }
}
