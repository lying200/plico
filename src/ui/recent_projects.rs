//! Project picker and welcome list share a bounded name and path column.
use super::*;
use gpui_kit::component::{
    menu::{PopupMenu, PopupMenuLayout},
    scroll::ScrollbarMode,
};
use std::path::Path;

const ICON: f32 = 20.;
const GAP: f32 = 8.;
const GUTTER: f32 = 16.;
const ROW: f32 = 52.;
const INSETS: f32 = 24.;

fn picker_bound(window: &Window) -> Pixels {
    // Reserve the toolbar space to the left of the anchor and the right window inset.
    (window.viewport_size().width - px(100.)).max(px(0.))
}

fn picker_layout(
    window: &Window,
    preferred: Pixels,
    recent_count: usize,
    show_branch: bool,
) -> PopupMenuLayout {
    let limit = window.viewport_size().height * 0.75;
    // PopupMenu uses a 0.125 rem gap. The header includes two small actions,
    // two dividers, two section titles and the current project (+ branch).
    let gap = window.rem_size() * 0.125;
    let step = px(ROW - 2.) + gap;
    let header =
        px(2. * 20. + 2. + 2. * 18. + ROW + if show_branch { 18. } else { 0. }) + gap * 12.;
    let rows = ((limit - header).as_f32() / step.as_f32()).floor().max(0.);
    let overflow = recent_count > rows as usize;
    PopupMenuLayout {
        width: preferred.min(picker_bound(window)),
        max_height: if overflow {
            limit.min(header + step * rows.max(1.))
        } else {
            limit
        },
        scrollbar_mode: overflow.then_some(ScrollbarMode::Always),
    }
}

fn path_tooltip(full: String, window: &mut Window, cx: &mut App) -> AnyView {
    let width = (window.viewport_size().width - px(48.)).clamp(px(0.), px(560.));
    Tooltip::element(move |_, _| {
        div()
            .max_w(width)
            .min_w_0()
            .whitespace_normal()
            .child(full.clone())
    })
    .build(window, cx)
}

struct ProjectLabel {
    name: SharedString,
    path: SharedString,
    branch: Option<SharedString>,
}

impl ProjectLabel {
    fn new(path: &Path, branch: Option<&str>) -> Self {
        Self {
            name: path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
                .into(),
            path: project_display_path(path).into(),
            branch: branch.map(|s| s.to_owned().into()),
        }
    }

    fn width(&self, window: &Window, cx: &App) -> Pixels {
        let style = window.text_style();
        let measure = |text: &SharedString, size| {
            let mut font = style.font();
            font.family = cx.theme().font_family.clone();
            font.weight = FontWeight::NORMAL;
            let run = TextRun {
                len: text.len(),
                font,
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text.clone(), size, &[run], None)
                .width
        };
        let branch = self
            .branch
            .as_ref()
            .map_or(px(0.), |b| measure(b, px(12.)) + px(18.));
        measure(&self.name, cx.theme().font_size)
            .max(measure(&self.path, px(12.)))
            .max(branch)
    }

    fn render(&self, path: &Path, cx: &App) -> impl IntoElement {
        let muted = rgb(crate::ui_theme::palette(cx).muted);
        h_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .gap(px(GAP))
            .items_start()
            .child(project_avatar(path, ICON))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .font_weight(FontWeight::NORMAL)
                    .gap(px(2.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(cx.theme().font_size)
                            .line_height(px(18.))
                            .child(self.name.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(muted)
                            .truncate()
                            .child(self.path.clone()),
                    )
                    .when_some(self.branch.clone(), |column, branch| {
                        column.child(
                            h_flex()
                                .w_full()
                                .gap_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(muted)
                                .child(jb_icon("vcs_dark.svg").size(px(14.)).flex_shrink_0())
                                .child(div().min_w_0().truncate().child(branch)),
                        )
                    }),
            )
    }
}

impl Review {
    pub(super) fn project_picker(
        &self,
        mut menu: PopupMenu,
        owner: WeakEntity<Self>,
        window: &Window,
        cx: &App,
    ) -> PopupMenu {
        let disabled = self.operation.busy() || self.settings_open;
        let branch = self
            .snapshot
            .as_ref()
            .and_then(|s| s.current_branch.as_deref());
        let mut seen = HashSet::new();
        let mut width = px(280.);
        let mut recent_count = 0;
        let open = owner.clone();
        let clone = owner.clone();
        menu = menu
            .item(
                PopupMenuItem::new(t("Open…"))
                    .content_icon(jb_icon("open_dark.svg").size(px(16.)))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        let _ = open.update(cx, |s, cx| {
                            if !s.operation.busy() && !s.settings_open {
                                s.open(window, cx);
                            }
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(t("Clone Repository…"))
                    .content_icon(jb_icon("vcs_dark.svg").size(px(16.)))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        let _ = clone.update(cx, |s, cx| {
                            if !s.operation.busy() && !s.settings_open {
                                s.open_clone(window, cx);
                            }
                        });
                    }),
            );
        for (i, path) in std::iter::once(&self.repo.path)
            .chain(&self.recent_projects)
            .filter(|path| seen.insert(project_identity(path)))
            .enumerate()
        {
            recent_count = i; // The current project is row zero.
            if i == 0 {
                menu = menu.separator().label(t("Open Projects"));
            }
            if i == 1 {
                menu = menu.separator().label(t("Recent Projects"));
            }
            let label = ProjectLabel::new(path, if i == 0 { branch } else { None });
            // Include the popup and row insets, icon, gap and scrollbar.
            let preferred = label.width(window, cx) + px(INSETS + ICON + GAP + GUTTER + 4.);
            width = width.max(preferred);
            let item_path = path.clone();
            let row_height = if label.branch.is_some() {
                ROW + 18.
            } else {
                ROW
            };
            let target = path.clone();
            let select = owner.clone();
            menu = menu.item(
                PopupMenuItem::element(move |window, cx| {
                    h_flex()
                        .id(("project-picker-row", i))
                        .w((preferred.min(picker_bound(window)) - px(INSETS)).max(px(0.)))
                        .min_w_0()
                        .overflow_hidden()
                        .h(px(row_height - 2.))
                        .pr(px(GUTTER))
                        .child(label.render(&item_path, cx))
                        .when(preferred >= picker_bound(window), |row| {
                            let full = project_path_text(&item_path);
                            row.tooltip(move |w, cx| path_tooltip(full.clone(), w, cx))
                        })
                })
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    let _ = select.update(cx, |s, cx| {
                        if i != 0 && !s.operation.busy() && !s.settings_open {
                            s.choose_project_window(target.clone(), window, cx);
                        }
                    });
                }),
            );
        }
        let show_branch = branch.is_some();
        menu.viewport_layout(move |window| picker_layout(window, width, recent_count, show_branch))
            .select_first()
    }

    pub(super) fn recent_project_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = rgb(crate::ui_theme::palette(cx).hover);
        let selection = rgb(crate::ui_theme::palette(cx).selection);
        let rows = self.recent_projects.iter().enumerate().map(|(i, path)| {
            let open = path.clone();
            let remove = path.clone();
            let label = ProjectLabel::new(path, None);
            let full = project_path_text(path);
            h_flex()
                .id(("recent-project", i))
                .group("recent-project")
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .h(px(ROW))
                .pr(px(8.))
                .rounded(px(6.))
                .hover(move |s| s.bg(hover))
                .child(
                    gpui_kit::base::Button::new(("open-recent", i))
                        .accessibility_label(full.clone())
                        .rounded(px(6.))
                        .focus_visible(|style| style.bg(selection))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px(px(8.))
                        .child(label.render(path, cx))
                        .tooltip(move |w, cx| path_tooltip(full.clone(), w, cx))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.choose_project_window(open.clone(), w, cx)
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .invisible()
                        .group_hover("recent-project", |s| s.visible())
                        .child(
                            Button::new(("remove-recent", i))
                                .ghost()
                                .small()
                                .icon(jb_icon("closeSmall.svg"))
                                .tooltip(t("Remove from Recent Projects"))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    match plico::recent_projects::remove(&remove) {
                                        Ok(paths) => s.recent_projects = paths,
                                        Err(e) => s.error = Some(e.to_string()),
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("recent-projects-list")
                    .size_full()
                    .pr(px(GUTTER))
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .track_scroll(&self.recent_projects_scroll)
                    .children(rows),
            )
            .child(Scrollbar::vertical(&self.recent_projects_scroll).mode(ScrollbarMode::Always))
    }
}
