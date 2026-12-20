use super::*;
use gpui_kit::component::Icon;
pub(super) const FILTER: &[u8] = include_bytes!("../../../assets/icons/filter_dark.svg");
const CASE: &[u8] = include_bytes!("../../../assets/icons/matchCase_dark.svg");
const WORDS: &[u8] = include_bytes!("../../../assets/icons/exactWords_dark.svg");
const REGEX: &[u8] = include_bytes!("../../../assets/icons/regex_dark.svg");
use std::path::Path;

#[derive(Default, Clone, Copy)]
pub(super) struct Filters {
    pub mask: bool,
    case: bool,
    words: bool,
    regex: bool,
    direct: bool,
}
impl Filters {
    pub(super) fn compile(
        self,
        root: &Path,
        mask: &str,
        directory: Option<&str>,
    ) -> Result<scanner::Options, String> {
        let mut options = scanner::Options::default();
        options.case_sensitive = self.case;
        options.words = self.words;
        options.regex = self.regex;
        if self.mask {
            options = options.mask(mask)?;
        }
        if let Some(dir) = directory {
            options = options.directory(root, dir, !self.direct)?;
        }
        Ok(options)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeMode {
    Project,
    Directory,
    Named,
}

impl Panel {
    fn focus_query(&self, w: &mut Window, cx: &mut Context<Self>) {
        self.query.read(cx).focus_handle(cx).focus(w, cx);
    }
    pub(super) fn toggle_mask(&mut self, enabled: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.filters.mask = enabled;
        let field = if enabled { &self.mask } else { &self.query };
        field.read(cx).focus_handle(cx).focus(w, cx);
        field.update(cx, |s, cx| s.select_all(w, cx));
        self.update_query(cx);
    }
    pub(super) fn header(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.entity().downgrade();
        let enabled = self.filters.mask;
        let history = self.masks.clone();
        let focused = self.mask.read(cx).focus_handle(cx).is_focused(w);
        let active = self.mask.read(cx).value();
        let invalid =
            enabled && (active.trim().is_empty() || active.contains(';') || active.len() > 512);
        let muted = rgb(crate::ui_theme::color(cx, 0x787e89, 0x666c75));
        let p = crate::ui_theme::palette(cx);
        let border = if invalid {
            p.error
        } else if focused {
            crate::ui_theme::color(cx, 0x3574f0, 0x315fbd)
        } else {
            p.popup_border
        };
        h_flex()
            .h(px(37.))
            .px(px(20.))
            .gap(px(8.))
            .border_b_1()
            .border_color(rgb(p.popup_border))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("Find in Files")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(self.count()),
            )
            .child(
                crate::ui_style::checkbox("search-mask-enabled", cx)
                    .checked(enabled)
                    .label(t("File mask:"))
                    .on_click(cx.listener(|s, enabled, w, cx| s.toggle_mask(*enabled, w, cx))),
            )
            .child(
                h_flex()
                    .h(px(25.))
                    .w(px(
                        (active.chars().count() as f32 * 7. + 38.).clamp(78., 165.)
                    ))
                    .rounded(px(4.))
                    .bg(rgb(p.background))
                    .border_1()
                    .border_color(rgb(border))
                    .when(focused, |v| v.border_2())
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.mask)
                                .small()
                                .appearance(false)
                                .disabled(!enabled),
                        ),
                    )
                    .child(
                        Button::new("file-mask-history")
                            .ghost()
                            .small()
                            .w(px(23.))
                            .disabled(!enabled)
                            .icon(jb_icon("chevronDown_dark.svg").size(px(11.)))
                            .dropdown_menu(move |mut menu, _, _| {
                                for value in &history {
                                    let owner = owner.clone();
                                    let value = value.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(value.clone())
                                            .checked(value == active)
                                            .on_click(move |_, w, cx| {
                                                let _ = owner.update(cx, |s, cx| {
                                                    s.mask.update(cx, |field, cx| {
                                                        field.set_value(value.clone(), w, cx)
                                                    });
                                                    s.toggle_mask(true, w, cx);
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
            )
            .child(
                Button::new("filter-folders")
                    .small()
                    .ghost()
                    .selected(self.temporary_visible || self.exclude_enabled)
                    .tooltip(t("Temporary exclusions"))
                    .icon(Icon::default().data(FILTER).size(px(16.)))
                    .when(self.exclude_enabled, |b| b.label(t("Exclude")))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.temporary_visible = !s.temporary_visible;
                        if s.temporary_visible {
                            s.exclude.read(cx).focus_handle(cx).focus(w, cx);
                        } else {
                            s.focus_query(w, cx)
                        }
                        cx.notify();
                    })),
            )
    }
    pub(super) fn options(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        h_flex().gap(px(4.)).children(
            [
                (CASE, "Match Case", self.filters.case),
                (WORDS, "Words", self.filters.words),
                (REGEX, "Regex", self.filters.regex),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (label, hint, enabled))| {
                Button::new(("find-option", i))
                    .ghost()
                    .small()
                    .icon(Icon::default().data(label).size(px(16.)))
                    .accessibility_label(t(hint))
                    .tooltip(t(hint))
                    .size(px(22.))
                    .rounded(px(4.))
                    .when(enabled, |b| {
                        b.bg(rgb(crate::ui_theme::color(cx, 0x315ca9, 0xb8d4ff)))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let f = &mut s.filters;
                        match i {
                            0 => f.case = !f.case,
                            1 => {
                                f.words = !f.words;
                                f.regex = false
                            }
                            _ => {
                                f.regex = !f.regex;
                                f.words = false
                            }
                        }
                        s.focus_query(w, cx);
                        s.update_query(cx);
                    }))
            }),
        )
    }
    pub(super) fn scope_changed(&mut self, cx: &mut Context<Self>) {
        match Scopes::load(&self.root) {
            Ok(scopes) => {
                self.from_results = false;
                self.scopes = scopes;
                self.last_scope = self.scopes.selected(self.files_only).map(str::to_owned);
                if self.scopes.selected(self.files_only).is_some() {
                    self.mode = RangeMode::Named;
                }
                self.update_query(cx);
            }
            Err(error) => self.scope_error(error, cx),
        }
    }
    fn scope_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.stop();
        self.loading = false;
        self.error = Some(error);
        self.results = Results::default();
        cx.notify();
    }
    pub(super) fn choose(
        &mut self,
        mode: RangeMode,
        name: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = Scopes::load(&self.root).and_then(|mut scopes| {
            if scopes.selected(self.files_only) != name.as_deref() {
                scopes.select(self.files_only, name);
                scopes.save(&self.root)?;
            }
            Ok(scopes)
        });
        match result {
            Ok(scopes) => {
                self.from_results = false;
                self.scopes = scopes;
                if mode == RangeMode::Named {
                    self.last_scope = self.scopes.selected(self.files_only).map(str::to_owned);
                }
                self.mode = mode;
                if mode == RangeMode::Directory {
                    self.directory.read(cx).focus_handle(cx).focus(w, cx);
                    self.directory.update(cx, |s, cx| s.select_all(w, cx));
                } else {
                    self.focus_query(w, cx);
                }
                self.update_query(cx);
            }
            Err(error) => self.scope_error(error, cx),
        }
    }
    pub(super) fn scope_picker(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let files = self.files_only;
        let default = if files {
            t("Project Files")
        } else {
            t("All Places")
        };
        let selected = self.scopes.selected(files).map(str::to_owned);
        let names = self
            .scopes
            .items
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>();
        let owner = cx.entity().downgrade();
        let p = crate::ui_theme::palette(cx);
        Button::new("choose-scope")
            .ghost()
            .small()
            .h(px(24.))
            .px(px(6.))
            .rounded(px(4.))
            .when(!files, |v| {
                v.w(px(247.))
                    .border_1()
                    .border_color(rgb(p.popup_border))
                    .bg(rgb(p.background))
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(!files, |v| v.w_full())
                    .child(
                        div()
                            .truncate()
                            .max_w(px(203.))
                            .child(selected.clone().unwrap_or_else(|| default.into())),
                    )
                    .when(!files, |v| v.child(div().flex_1()))
                    .child(jb_icon("chevronDown_dark.svg").size(px(11.))),
            )
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu
                    .min_w(px(220.))
                    .max_w(px(380.))
                    .max_h(px(320.))
                    .scrollable(true);
                for name in std::iter::once(None).chain(names.iter().cloned().map(Some)) {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone().unwrap_or_else(|| default.into()))
                            .checked(name == selected)
                            .on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    s.choose(RangeMode::Named, name.clone(), w, cx)
                                });
                            }),
                    );
                }
                if files {
                    let owner = owner.clone();
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new(t("Edit Scopes…")).on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |s, cx| s.edit_scope(w, cx));
                            }),
                        );
                }
                menu
            })
    }
    pub(super) fn range_row(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let dir = self.directory.read(cx);
        let error =
            dir.value().is_empty() || self.error.as_deref() == Some(scanner::INVALID_DIRECTORY);
        let focused = dir.focus_handle(cx).is_focused(w);
        h_flex()
            .h(px(36.))
            .px(px(20.))
            .gap(px(5.))
            .text_size(px(11.5))
            .children(
                [
                    (RangeMode::Project, "In Project"),
                    (RangeMode::Directory, "Directory"),
                    (RangeMode::Named, "Scope"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (mode, label))| {
                    div()
                        .id(("find-range", i))
                        .cursor_pointer()
                        .px(px(7.))
                        .h(px(23.))
                        .line_height(px(23.))
                        .rounded(px(4.))
                        .when(self.mode == mode, |v| {
                            v.bg(rgb(crate::ui_theme::color(cx, 0x494b4e, 0xdfe2e7)))
                        })
                        .hover(|v| v.bg(rgb(p.hover)))
                        .child(t(label))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.mode != mode {
                                let name = if mode == RangeMode::Named {
                                    s.last_scope.clone()
                                } else {
                                    None
                                };
                                s.choose(mode, name, w, cx)
                            }
                        }))
                }),
            )
            .child(div().flex_1())
            .when(self.mode == RangeMode::Named, |v| {
                v.child(self.scope_picker(cx)).child(
                    Button::new("edit-scopes")
                        .small()
                        .w(px(24.))
                        .h(px(24.))
                        .label("…")
                        .tooltip(t("Edit Scopes…"))
                        .on_click(cx.listener(|s, _, w, cx| s.edit_scope(w, cx))),
                )
            })
            .when(self.mode == RangeMode::Directory, |v| {
                v.child(
                    div().w(px(251.)).child(
                        Input::new(&self.directory)
                            .small()
                            .cleanable(true)
                            .focus_bordered(false)
                            .border_color(rgb(if error {
                                p.error
                            } else if focused {
                                0x3574f0
                            } else {
                                p.popup_border
                            })),
                    ),
                )
                .child(
                    Button::new("recursive")
                        .small()
                        .ghost()
                        .selected(!self.filters.direct)
                        .icon(jb_icon("expandAll_dark.svg"))
                        .tooltip(t("Include subdirectories"))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.filters.direct = !s.filters.direct;
                            s.update_query(cx);
                        })),
                )
            })
    }
}
