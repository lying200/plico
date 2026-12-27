//! Read only indentation preferences, during the existing background file load.
//! No formatter, filesystem reads or indentation detection on the input path.
use ec4rs::{
    ConfigParser, Properties, PropertiesSource,
    property::{IndentSize, IndentStyle, TabWidth},
};
use gpui_kit::component::input::TabSize;
use std::{fs, io::Read, path::Path};

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Rules {
    tabs: Option<bool>,
    size: Option<usize>,
    width: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Indentation {
    pub step: TabSize,
    pub width: usize,
}

impl Rules {
    pub fn read(root: &Path, relative: &Path) -> Self {
        let path = root.join(relative);
        let mut configs = Vec::new();
        // Avoid blocking on named pipes, symlinks and unusually large files.
        const LIMIT: u64 = 256 * 1024;
        for parent in path.ancestors().skip(1) {
            let config = parent.join(".editorconfig");
            if !fs::symlink_metadata(&config).is_ok_and(|m| m.is_file() && m.len() <= LIMIT) {
                continue;
            }
            let Ok(file) = fs::File::open(config) else {
                continue;
            };
            let Ok(parser) = ConfigParser::new_buffered(file.take(LIMIT)) else {
                continue;
            };
            let stop = parser.is_root;
            configs.push((parent, parser));
            if stop {
                break;
            }
        }
        let mut props = Properties::new();
        for (parent, mut parser) in configs.into_iter().rev() {
            let mut updated = props.clone();
            if parser
                .apply_to(&mut updated, path.strip_prefix(parent).unwrap())
                .is_ok()
            {
                props = updated;
            }
        }
        props.use_fallbacks();
        let valid = |n: &usize| (1..=32).contains(n);
        Self {
            tabs: props
                .get::<IndentStyle>()
                .ok()
                .map(|s| s == IndentStyle::Tabs),
            size: match props.get::<IndentSize>() {
                Ok(IndentSize::Value(n)) if valid(&n) => Some(n),
                _ => None,
            },
            width: props
                .get::<TabWidth>()
                .ok()
                .map(|TabWidth::Value(n)| n)
                .filter(valid),
        }
    }

    pub fn resolve(self, text: &str, language: &str) -> Indentation {
        let inferred = if self.tabs.is_some() && self.size.is_some() {
            Self::default()
        } else {
            infer(text)
        };
        let default_size = match language {
            "javascript" | "typescript" | "tsx" | "json" | "yaml" | "html" | "css" | "xml"
            | "ruby" => 2,
            _ => 4,
        };
        let hard_tabs = self.tabs.or(inferred.tabs).unwrap_or(language == "go");
        let size = self.size.or(inferred.size).unwrap_or(default_size);
        let width = self.width.unwrap_or(size);
        Indentation {
            step: TabSize {
                tab_size: if hard_tabs { width } else { size },
                hard_tabs,
            },
            width,
        }
    }
}

/// Vote on level changes rather than absolute offsets. A run of equally
/// indented statements deep inside a function is not evidence of a wide step.
fn infer(text: &str) -> Rules {
    let mut votes = [0usize; 9];
    let (mut tabs, mut spaces) = (0, 0);
    let mut previous: Option<usize> = None;
    let sample = &text[..text.floor_char_boundary(64 * 1024)];
    for line in sample.lines().take(500) {
        let content = line.trim_start_matches([' ', '\t']);
        if content.is_empty() || content.starts_with("* ") {
            continue;
        }
        let depth = line.len() - content.len();
        if line.starts_with('\t') {
            tabs += 1;
            previous = None;
            continue;
        }
        if line[..depth].contains('\t') {
            previous = None;
            continue;
        }
        spaces += usize::from(depth > 0);
        if let Some(before) = previous {
            let delta = depth.abs_diff(before);
            if (1..=8).contains(&delta) {
                votes[delta] += 1;
            }
        }
        previous = Some(depth);
    }
    if tabs > spaces {
        return Rules {
            tabs: Some(true),
            ..Default::default()
        };
    }
    if spaces <= 4 * tabs {
        return Rules::default();
    }
    let total: usize = votes.iter().sum();
    let size = (1..=8).find(|&step| votes[step] >= 2 && votes[step] * 5 >= total * 4);
    Rules {
        tabs: Some(false),
        size,
        width: None,
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    use super::*;
    #[test]
    fn nested_config_overrides_and_unsets_without_touching_the_file() {
        let root = std::env::temp_dir().join(format!("indent-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join(".editorconfig"),
            "root=true\n[*]\nindent_style=tab\nindent_size=4\n[*.{ts,tsx}]\nindent_style=space\nindent_size=2\n").unwrap();
        fs::write(root.join("src/.editorconfig"),
            "[*.ts]\nindent_size=3\ntab_width=6\n[*.tsx]\nindent_size=unset\n[*.java]\nindent_size=tab\ntab_width=8\n[*.json]\nindent_size=0\ntab_width=999999999\n").unwrap();
        let check = |file: &str, language: &str| {
            let i = Rules::read(&root, Path::new(file)).resolve("a\n    b\nc", language);
            (i.step.hard_tabs, i.step.tab_size, i.width)
        };
        assert_eq!(check("src/Sample.java", "java"), (true, 8, 8));
        assert_eq!(check("src/test.ts", "typescript"), (false, 3, 6));
        assert_eq!(check("test.ts", "typescript"), (false, 2, 2));
        assert_eq!(check("src/test.tsx", "tsx"), (false, 4, 4));
        assert_eq!(check("src/test.json", "json"), (true, 4, 4));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn detection_is_bounded_and_defers_to_configured_fields() {
        let resolve = |text: &str| Rules::default().resolve(text, "rust").step;
        assert!(resolve("a\n\tb\n\t\tc\n").hard_tabs);
        assert_eq!(resolve("a\n  b\n    c\n  d\n").tab_size, 2);
        assert_eq!(resolve("a\n      x\n    y\n").tab_size, 4);
        assert_eq!(
            resolve(&format!("{}界\n  a\nb\n  c", "x".repeat(65535))).tab_size,
            4
        );
        assert_eq!(Rules::default().resolve("", "json").step.tab_size, 2);
        assert!(Rules::default().resolve("", "go").step.hard_tabs);
    }
}
