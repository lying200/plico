//! A declaration is recognizable by its signature, container and location.
//! Keep the full path available without letting it consume the code column.
use super::*;
use gpui_kit::component::{
    menu::{PopupMenu, PopupMenuLayout},
    scroll::ScrollbarMode,
};
use std::path::Path;

// Two roots can provide the same filename and even the same line number.
// Show the nearest distinguishing directory, not the entire common prefix.
fn distinct_root<'a>(path: &'a Path, others: impl Iterator<Item = &'a Path>) -> Option<String> {
    let depth = others
        .filter(|p| *p != path && p.file_name() == path.file_name())
        .map(|p| {
            path.iter()
                .rev()
                .zip(p.iter().rev())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()?;
    Some(
        path.iter()
            .rev()
            .nth(depth)
            .map_or_else(|| ".".to_owned(), |s| s.to_string_lossy().into_owned()),
    )
}

struct Row {
    name: String,
    owner: Option<String>,
    location: String,
    detail: String,
}

impl Row {
    fn new(path: &Path, line: u32, column: u32, signature: &str, usage: bool) -> Self {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let detail = format!("{}:{}:{}\n{}", path.display(), line, column, signature);
        if usage {
            return Self {
                name: signature.into(),
                owner: None,
                location: format!("{file}:{line}:{column}"),
                detail,
            };
        }
        let method = (path.extension().is_some_and(|e| e == "java"))
            .then(|| signature.split_once('('))
            .flatten()
            .and_then(|(prefix, args)| {
                prefix
                    .rsplit_once('.')
                    .map(|(owner, method)| (owner, format!("{method}({args}")))
            });
        if let Some((owner, name)) = method {
            let module = path
                .ancestors()
                .find(|p| p.ends_with("src"))
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .map(|p| p.to_string_lossy());
            return Self {
                name,
                owner: Some(format!("({owner})")),
                location: format!("{}:{line}", module.unwrap_or(file)),
                detail,
            };
        }
        Self {
            name: signature.into(),
            owner: None,
            location: format!("{file}:{line}"),
            detail,
        }
    }

    fn item(self, path: PathBuf, index: usize) -> PopupMenuItem {
        PopupMenuItem::element(move |window, cx| {
            let muted = rgb(crate::ui_theme::palette(cx).muted);
            let full = self.detail.clone();
            let width = (window.viewport_size().width - px(48.)).clamp(px(0.), px(640.));
            h_flex()
                .id(("definition-target", index))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap_x(px(6.))
                .tooltip(move |window, cx| {
                    let full = full.clone();
                    Tooltip::element(move |_, _| {
                        div().max_w(width).whitespace_normal().child(full.clone())
                    })
                    .build(window, cx)
                })
                .child(if self.owner.is_some() {
                    let color = rgb(crate::ui_theme::color(cx, 0xf28b72, 0xb04930));
                    h_flex()
                        .size(px(14.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(color)
                        .text_color(color)
                        .text_size(px(10.))
                        .child("m")
                        .into_any_element()
                } else {
                    img(file_icon(&path, cx))
                        .size(px(16.))
                        .flex_shrink_0()
                        .into_any_element()
                })
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .gap_x(px(7.))
                        .overflow_hidden()
                        .font_family(crate::ui_font::editor_family(cx))
                        .child(div().min_w_0().truncate().child(self.name.clone()))
                        .when_some(self.owner.clone(), |this, owner| {
                            this.child(
                                div()
                                    .max_w(relative(0.48))
                                    .min_w_0()
                                    .truncate()
                                    .text_color(muted)
                                    .child(owner),
                            )
                        }),
                )
                .child(
                    div()
                        .max_w(relative(0.36))
                        .flex_shrink_0()
                        .truncate()
                        .text_color(muted)
                        .text_sm()
                        .child(self.location.clone()),
                )
        })
    }
}

pub(super) fn build(
    menu: PopupMenu,
    matches: Matches,
    select: impl Fn(Target, &mut Window, &mut App) + Clone + 'static,
) -> PopupMenu {
    let count = matches.targets.len();
    let title = if matches.usages {
        let title = match (matches.open_files, matches.incomplete) {
            (false, false) => "Calls in This File",
            (true, false) => "Calls in Open Files",
            (_, true) => "Calls (partial results)",
        };
        format!("{}  ·  {count}", t(title))
    } else if matches.incomplete {
        t("Choose Declaration (partial results)").to_string()
    } else {
        t("Choose Declaration").to_string()
    };
    let mut preferred = 280.;
    let mut menu = menu.disabled_opacity(1.).scrollable(true).item(
        PopupMenuItem::element(move |_, cx| {
            h_flex()
                .flex_1()
                .min_w_0()
                .justify_center()
                .h(px(24.))
                .text_color(rgb(crate::ui_theme::palette(cx).foreground))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.clone())
        })
        .disabled(true),
    );
    for (index, target) in matches.targets.iter().enumerate() {
        let mut row = Row::new(
            &target.path,
            target.line + 1,
            target.column + 1,
            &target.signature,
            matches.usages,
        );
        if let Some(root) = distinct_root(
            &target.path,
            matches.targets.iter().map(|t| t.path.as_path()),
        ) && !row.location.starts_with(&format!("{root}:"))
        {
            row.location = format!("{root}/{}", row.location);
        }
        let target = target.clone();
        let chars = row.name.chars().count()
            + row.owner.as_ref().map_or(0, |s| s.chars().count())
            + row.location.chars().count();
        preferred = f32::max(preferred, 76. + chars as f32 * 8.);
        let select = select.clone();
        menu = menu.item(
            row.item(target.path.clone(), index)
                .on_click(move |_, window, cx| select(target.clone(), window, cx)),
        );
    }
    menu.viewport_layout(move |window| {
        let size = window.viewport_size();
        let width = px(preferred.min(640.)).min((size.width - px(32.)).max(px(0.)));
        let step = px(26.) + window.rem_size() * 0.125;
        let rows = ((size.height * 0.65 - px(34.)).as_f32() / step.as_f32())
            .floor()
            .clamp(1., 16.);
        PopupMenuLayout {
            width,
            max_height: px(34.) + step * rows,
            scrollbar_mode: (count > rows as usize).then_some(ScrollbarMode::Always),
        }
    })
    .select_first()
}

#[cfg(test)]
#[core::prelude::v1::test]
fn compact_labels_keep_container_coordinates_and_full_source_path() {
    let path = Path::new("spring-core/src/main/java/org/acme/Settings.java");
    let test = Path::new("spring-core/src/test/java/org/acme/Settings.java");
    assert_eq!(
        distinct_root(path, [path, test].into_iter()).as_deref(),
        Some("main")
    );
    assert_eq!(distinct_root(path, [path, path].into_iter()), None);
    let row = Row::new(
        path,
        35,
        13,
        "Settings.setProperty(java.lang.String, Object)",
        false,
    );
    assert_eq!(row.name, "setProperty(java.lang.String, Object)");
    assert_eq!(row.owner.as_deref(), Some("(Settings)"));
    assert_eq!(row.location, "spring-core:35");
    assert!(row.detail.contains("Settings.java:35:13"));
    let usage = Row::new(path, 38, 12, "obj.setProperty(name, value);", true);
    assert_eq!(usage.name, "obj.setProperty(name, value);");
    assert!(usage.owner.is_none());
    assert_eq!(usage.location, "Settings.java:38:12");
}
