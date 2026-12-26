//! Main-window settings coordination.
//! Private implementation; shared lifecycle state remains owned by Review.
use super::*;
mod shortcuts;
mod switching;

struct FilePreview(bool);
impl Global for FilePreview {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Language = 0,
    Git = 1,
    EditorTabs = 3,
    Appearance = 4,
    EditorFont = 5,
    GitHub = 6,
    GitLab = 7,
    Keymap = 8,
}

const GROUPS: [(&str, &[(Page, &str)]); 4] = [
    (
        "Appearance & Behavior",
        &[
            (Page::Appearance, "Appearance"),
            (Page::Language, "Language"),
        ],
    ),
    ("Keymap", &[(Page::Keymap, "Keymap")]),
    (
        "Editor",
        &[
            (Page::EditorFont, "Font"),
            (Page::EditorTabs, "Editor Tabs"),
        ],
    ),
    (
        "Version Control",
        &[
            (Page::Git, "Git"),
            (Page::GitHub, "GitHub"),
            (Page::GitLab, "GitLab"),
        ],
    ),
];

pub(super) struct SettingsDraft {
    switching: bool,
    collapsed: [bool; GROUPS.len()],
    #[cfg(windows)]
    pub(super) zoom_input: Entity<InputState>,
    fonts: crate::ui_font::Preferences,
    section: Page,
    keymap: Option<Entity<shortcuts::Panel>>,
    language: Language,
    file_preview: bool,
    git: Option<Entity<crate::update_settings::Settings>>,
    github: Entity<crate::hosting_settings::Settings>,
    gitlab: Entity<crate::hosting_settings::Settings>,
    loading: bool,
    error: Option<String>,
}

impl Review {
    pub(super) fn set_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(error) = layout_preferences::save_language(language) {
            if let Some(draft) = &mut self.settings_draft {
                draft.section = Page::Language;
                draft.error = Some(format!("{}: {error}", t("Settings could not be saved")));
            }
            cx.notify();
            return false;
        }
        i18n::apply(language);
        gpui_kit::component::set_locale(if i18n::is_chinese() { "zh-CN" } else { "en" });
        self.sync_language(window, cx);
        cx.refresh_windows();
        cx.notify();
        true
    }
    // Language is application-wide. Each retained window synchronizes its
    // inputs on redraw, without rebuilding them or changing their text/focus.
    pub(super) fn sync_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chinese = i18n::is_chinese();
        if self.ui_chinese == chinese {
            return;
        }
        self.ui_chinese = chinese;
        self.filter_search.update(cx, |input, cx| {
            input.set_placeholder(t("Text or hash"), window, cx)
        });
        self.branch_search.update(cx, |input, cx| {
            input.set_placeholder(t("Branches and Tags"), window, cx)
        });
        self.branch_popup.input.update(cx, |input, cx| {
            input.set_placeholder(t("Search for branches and actions"), window, cx)
        });
        if self.branch_popup.open {
            self.apply_repository_search(cx);
        }
    }
    fn settings_modified(&self, cx: &App) -> bool {
        let Some(draft) = &self.settings_draft else {
            return false;
        };
        #[cfg(windows)]
        if layout_preferences::parse_zoom(&draft.zoom_input.read(cx).value())
            != Some(super::zoom::percent(cx))
        {
            return true;
        }
        draft
            .keymap
            .as_ref()
            .is_some_and(|panel| panel.read(cx).modified(cx))
            || draft.fonts != crate::ui_font::Preferences::current(cx)
            || draft.github.read(cx).modified(cx)
            || draft.gitlab.read(cx).modified(cx)
            || draft.language != i18n::preference()
            || draft.file_preview != self.file_preview
            || draft
                .git
                .as_ref()
                .is_some_and(|git| git.read(cx).modified())
    }

    pub(super) fn init_file_preview(window: &Window, cx: &mut Context<Self>) -> bool {
        if !cx.has_global::<FilePreview>() {
            cx.set_global(FilePreview(layout_preferences::load_file_preview()));
        }
        cx.observe_global_in::<FilePreview>(window, |s, _, cx| {
            s.sync_file_preview(cx);
        })
        .detach();
        cx.global::<FilePreview>().0
    }

    fn sync_file_preview(&mut self, cx: &mut Context<Self>) {
        let file_preview = cx.global::<FilePreview>().0;
        if self.file_preview == file_preview {
            return;
        }
        self.file_preview = file_preview;
        if let Some(view) = &self.project_view {
            view.update(cx, |v, cx| v.set_preview_enabled(file_preview, cx));
        }
        if !file_preview {
            for tab in &self.file_tabs {
                tab.update(cx, |t, _| t.preview = false);
            }
        }
        cx.notify();
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_project_preview(cx);
        if self.settings_open || !self.claim_settings(window, cx) {
            return;
        }
        self.sync_file_preview(cx);
        self.settings_session = self.settings_session.wrapping_add(1);
        let github = crate::hosting_settings::Settings::new(
            plico::hosting::Provider::GitHub,
            self.repo.path.clone(),
            window,
            cx,
        );
        let gitlab = crate::hosting_settings::Settings::new(
            plico::hosting::Provider::GitLab,
            self.repo.path.clone(),
            window,
            cx,
        );
        cx.observe(&github, |_, _, cx| cx.notify()).detach();
        cx.observe(&gitlab, |_, _, cx| cx.notify()).detach();
        self.settings_draft = Some(SettingsDraft {
            fonts: crate::ui_font::Preferences::current(cx),
            section: Page::Appearance,
            keymap: None,
            switching: false,
            collapsed: [false; GROUPS.len()],
            #[cfg(windows)]
            zoom_input: Self::zoom_input(window, cx),
            language: i18n::preference(),
            file_preview: self.file_preview,
            git: None,
            github,
            gitlab,
            loading: false,
            error: None,
        });
        self.settings_open = true;
        let owner = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let body_owner = owner.clone();
            let confirm_owner = owner.clone();
            let close_owner = owner.clone();
            let title = owner
                .update(cx, |s, _| {
                    if s.welcome {
                        t("Settings").to_owned()
                    } else {
                        format!(
                            "{} – {}",
                            t("Settings"),
                            s.repo
                                .path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                        )
                    }
                })
                .unwrap_or_else(|_| t("Settings").to_owned());
            dialog
                .title(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(gpui_kit::img(crate::assets::APP_ICON).size(px(16.)))
                        .text_size(cx.theme().font_size)
                        .font_weight(FontWeight::NORMAL)
                        .child(div().min_w_0().truncate().child(title)),
                )
                .pt(px(10.))
                .pb_0()
                .pl(px(12.))
                .w(px(900.).min(window.viewport_size().width - px(32.)))
                .h(px(700.).min(window.viewport_size().height - px(24.)))
                .centered(true)
                .overlay_closable(false)
                .content(move |body, window, cx| {
                    let panel = body_owner
                        .update(cx, |s, cx| {
                            if s.settings_draft.is_some() {
                                s.settings_panel(window.viewport_size().width, cx)
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            }
                        })
                        .unwrap_or_else(|_| div().into_any_element());
                    body.p_0().min_h_0().overflow_hidden().child(panel)
                })
                .on_ok(move |_, window, cx| {
                    confirm_owner
                        .update(cx, |s, cx| {
                            s.apply_settings(true, window, cx);
                            !s.settings_open
                        })
                        .unwrap_or(true)
                })
                .on_close(move |_, _, cx| {
                    let _ = close_owner.update(cx, |s, cx| s.close_settings(cx));
                })
        });
        cx.notify();
    }
    pub(super) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.settings_draft = None;
        cx.notify();
    }
    pub(super) fn apply_settings(
        &mut self,
        close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &self.settings_draft else {
            return;
        };
        if draft.loading || self.operation.busy() {
            return;
        }
        #[cfg(windows)]
        if !self.confirm_zoom(cx) {
            self.select_settings_page(Page::Appearance, window, cx);
            return;
        }
        let fonts = draft.fonts.clone();
        for (page, accounts) in [
            (Page::GitHub, draft.github.clone()),
            (Page::GitLab, draft.gitlab.clone()),
        ] {
            if !accounts.update(cx, |s, cx| s.save(cx)) {
                if let Some(d) = &mut self.settings_draft {
                    d.section = page;
                }
                cx.notify();
                return;
            }
        }
        let draft = self.settings_draft.as_ref().unwrap();
        let (language, file_preview, git) = (draft.language, draft.file_preview, draft.git.clone());
        if let Some(draft) = &mut self.settings_draft {
            draft.error = None;
        }
        if let Some(git) = git {
            if !git.update(cx, |s, cx| s.save(cx)) {
                if let Some(d) = &mut self.settings_draft {
                    d.section = Page::Git;
                }
                cx.notify();
                return;
            }
        }
        if language != i18n::preference() && !self.set_language(language, window, cx) {
            return;
        }
        if file_preview != self.file_preview {
            if let Err(error) = layout_preferences::save_file_preview(file_preview) {
                if let Some(d) = &mut self.settings_draft {
                    d.section = Page::EditorTabs;
                    d.error = Some(format!("{}: {error}", t("Settings could not be saved")));
                }
                cx.notify();
                return;
            }
            cx.set_global(FilePreview(file_preview));
            self.sync_file_preview(cx);
        }
        if fonts != crate::ui_font::Preferences::current(cx) {
            if let Err(error) = fonts.save() {
                if let Some(d) = &mut self.settings_draft {
                    d.error = Some(format!("{}: {error}", t("Settings could not be saved")));
                }
                cx.notify();
                return;
            }
            fonts.apply(cx);
        }
        if let Some(panel) = self.settings_draft.as_ref().and_then(|d| d.keymap.clone())
            && panel.read(cx).modified(cx)
            && let Err(error) = panel.update(cx, |panel, cx| panel.apply(cx))
        {
            if let Some(d) = &mut self.settings_draft {
                d.section = Page::Keymap;
                d.error = Some(format!("{} · {error}", t("Settings could not be saved")));
            }
            cx.notify();
            return;
        }
        if close {
            self.close_settings(cx);
        }
        cx.notify();
    }
    pub(super) fn open_update_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || self.operation.busy() {
            return;
        }
        let Some(draft) = &mut self.settings_draft else {
            return;
        };
        if draft.git.is_some() || draft.loading {
            return;
        }
        draft.loading = true;
        draft.error = None;
        let session = self.settings_session;
        let repo = self.repo.clone();
        let path = repo.path.clone();
        cx.spawn_in(window, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    plico::update_preferences::for_repository(&repo, &Cancel::default()).map(
                        |(path, preferences)| {
                            let show = plico::project_update_preferences::load_show_options(
                                &path.with_file_name("project-update-options"),
                            );
                            (path, preferences, show)
                        },
                    )
                })
                .await;
            let _ = wx.update(|_, cx| {
                let _ = this.update(cx, |s, cx| {
                    if s.repo.path != path || !s.settings_open || s.settings_session != session {
                        return;
                    }
                    let Some(draft) = &mut s.settings_draft else {
                        return;
                    };
                    draft.loading = false;
                    match result {
                        Ok((path, preferences, show)) => {
                            let git = crate::update_settings::new(path, preferences, show, cx);
                            cx.observe(&git, |_, _, cx| cx.notify()).detach();
                            draft.git = Some(git);
                        }
                        Err(error) => draft.error = Some(error),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }
    fn select_settings_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.settings_draft {
            draft.section = page;
            if page == Page::Keymap && draft.keymap.is_none() {
                let panel = cx.new(|cx| shortcuts::Panel::new(window, cx));
                cx.observe(&panel, |_, _, cx| cx.notify()).detach();
                draft.keymap = Some(panel);
            }
            if page == Page::Git {
                self.open_update_settings(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn settings_panel(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let draft = self
            .settings_draft
            .as_ref()
            .expect("Open settings have a draft");
        let modified = self.settings_modified(cx);
        let palette = crate::ui_theme::palette(cx);
        let compact = width < px(860.);
        let narrow = width < px(600.);
        let single_column = width < px(440.);
        let tiny = width < px(310.);
        let mut short_title = "";
        let mut navigation = v_flex()
            .id("settings-navigation")
            .overflow_y_scroll()
            .w(if narrow {
                px(138.)
            } else if compact {
                px(192.)
            } else {
                px(242.)
            })
            .flex_shrink_0()
            .py_2();
        let mut title = String::new();
        for (index, (group, pages)) in GROUPS.into_iter().enumerate() {
            if group == "Keymap" {
                let selected = draft.section == Page::Keymap;
                if selected {
                    short_title = t(group);
                    title = t(group).to_owned();
                }
                navigation = navigation.child(
                    Button::new(("settings-section", Page::Keymap as usize))
                        .ghost()
                        .flex_shrink_0()
                        .h(text_row_height(25., 6., cx))
                        .rounded(px(0.))
                        .px_1()
                        .accessibility_label(t(group))
                        .child(
                            div()
                                .w_full()
                                .pl(px(24.))
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t(group)),
                        )
                        .selected(selected)
                        .when(selected, |b| b.bg(rgb(palette.selection)))
                        .on_click(
                            cx.listener(|s, _, w, cx| s.select_settings_page(Page::Keymap, w, cx)),
                        ),
                );
                continue;
            }
            let closed = draft.collapsed[index];
            let arrow = if closed {
                "chevronRight_dark.svg"
            } else {
                "chevronDown_dark.svg"
            };
            navigation = navigation.child(
                Button::new(("settings-group", index))
                    .ghost()
                    .rounded(px(0.))
                    .flex_shrink_0()
                    .h(text_row_height(25., 6., cx))
                    .px_1()
                    .accessibility_label(t(group))
                    .child(
                        h_flex()
                            .w_full()
                            .pl_1()
                            .gap_1()
                            .child(jb_icon(arrow).size(px(16.)))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t(group)),
                            ),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = &mut s.settings_draft {
                            d.collapsed[index] = !d.collapsed[index];
                        }
                        cx.notify();
                    })),
            );
            for &(section, label) in pages {
                let selected = draft.section == section;
                if selected {
                    short_title = t(label);
                    title = format!("{}  ›  {}", t(group), t(label));
                }
                if closed {
                    continue;
                }
                navigation = navigation.child(
                    Button::new(("settings-section", section as usize))
                        .ghost()
                        .flex_shrink_0()
                        .px_0()
                        .h(text_row_height(25., 6., cx))
                        .rounded(px(0.))
                        .accessibility_label(t(label))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .pl(if narrow { px(22.) } else { px(48.) })
                                .child(t(label)),
                        )
                        .selected(selected)
                        .when(selected, |b| b.bg(rgb(palette.selection)))
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.select_settings_page(section, w, cx)),
                        ),
                );
            }
        }
        let heading = |name| {
            h_flex()
                .gap_2()
                .mt_2()
                .child(t(name))
                .child(div().h(px(1.)).flex_1().bg(rgb(palette.border)))
        };
        let mut content = v_flex()
            .w_full()
            .min_w_0()
            .px(if narrow { px(8.) } else { px(16.) })
            .pt_3()
            .pb_4()
            .gap_4()
            .when(!single_column, |v| {
                v.child(
                    div()
                        .text_size(cx.theme().font_size)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
            })
            .when(single_column, |v| {
                let owner = cx.entity().downgrade();
                v.child(
                    Button::new("settings-page")
                        .max_w_full()
                        .label(short_title)
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, window, _| {
                            menu = menu
                                .scrollable(true)
                                .max_h(window.viewport_size().height - px(32.));
                            for (_, pages) in GROUPS {
                                for &(page, name) in pages {
                                    let owner = owner.clone();
                                    menu = menu.item(PopupMenuItem::new(t(name)).on_click(
                                        move |_, w, cx| {
                                            let _ = owner.update(cx, |s, cx| {
                                                s.select_settings_page(page, w, cx)
                                            });
                                        },
                                    ));
                                }
                            }
                            menu
                        }),
                )
            });
        content = match draft.section {
            Page::Keymap => content.h_full().min_h_0().gap_2().children(draft.keymap.clone()),
            Page::Appearance | Page::EditorFont => {
                let editor = draft.section == Page::EditorFont;
                let family = if editor {
                    &draft.fonts.editor_family
                } else {
                    &draft.fonts.ui_family
                };
                let size = if editor {
                    draft.fonts.editor_size
                } else {
                    draft.fonts.ui_size
                };
                let owner = cx.entity().downgrade();
                let sizes_owner = owner.clone();
                if !editor {
                    let theme_owner = owner.clone();
                    content = content.child(
                        h_flex().flex_wrap().gap_2().items_center().child(t("Theme:")).child(
                            Button::new("appearance-theme")
                                .w(px(182.)).max_w_full().h(px(28.))
                                .label(crate::ui_theme::current(cx).label())
                                .dropdown_caret(true)
                                .dropdown_menu(move |mut menu, _, cx| {
                                    use layout_preferences::IslandsTheme;
                                    for theme in [IslandsTheme::Dark, IslandsTheme::Light] {
                                        let owner = theme_owner.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(theme.label())
                                                .checked(crate::ui_theme::current(cx) == theme)
                                                .on_click(move |_, _, cx| {
                                                    let result = crate::ui_theme::select(theme, cx);
                                                    let _ = owner.update(cx, |s, cx| {
                                                        if let Some(draft) = &mut s.settings_draft {
                                                            draft.error = result.err().map(|error| {
                                                                format!("{}: {error}", t("Settings could not be saved"))
                                                            });
                                                        }
                                                        cx.notify();
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        ),
                    );
                    #[cfg(windows)]
                    {content = content.child(heading("Accessibility")).child(self.zoom_control(compact,cx));}
                    content = content.child(heading("UI Font"));
                }
                content
                    .child(
                        h_flex().flex_wrap().gap_2().items_center().child(t("Font:")).child(
                            Button::new("font-family")
                                .w(px(260.)).max_w_full().h(px(28.))
                                .label(family.clone())
                                .dropdown_caret(true)
                                .dropdown_menu(move |mut menu, _, cx| {
                                    let mut names = cx.text_system().all_font_names();
                                    names.push(crate::ui_font::family().into());
                                    names.push("JetBrains Mono".into());
                                    names.sort();
                                    names.dedup();
                                    menu = menu.scrollable(true).max_h(px(320.));
                                    for name in names {
                                        let owner = owner.clone();
                                        menu =
                                            menu.item(PopupMenuItem::new(name.clone()).on_click(
                                                move |_, _, cx| {
                                                    let _ = owner.update(cx, |s, cx| {
                                                        if let Some(d) = &mut s.settings_draft {
                                                            if editor {
                                                                d.fonts.editor_family =
                                                                    name.clone();
                                                            } else {
                                                                d.fonts.ui_family = name.clone();
                                                            }
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            ));
                                    }
                                    menu
                                }),
                        ).child(t("Size:")).child(
                            Button::new("font-size")
                                .w(px(90.)).h(px(28.))
                                .label(size.to_string())
                                .dropdown_caret(true)
                                .dropdown_menu(move |mut menu, _, _| {
                                    menu = menu.scrollable(true).max_h(px(280.));
                                    for size in 9..=if editor { 40 } else { 32 } {
                                        let owner = sizes_owner.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(size.to_string()).on_click(
                                                move |_, _, cx| {
                                                    let _ = owner.update(cx, |s, cx| {
                                                        if let Some(d) = &mut s.settings_draft {
                                                            if editor {
                                                                d.fonts.editor_size = size;
                                                            } else {
                                                                d.fonts.ui_size = size;
                                                            }
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        );
                                    }
                                    menu
                                }),
                        ),
                    )
                    .child(heading("Preview"))
                    .child(
                        div()
                            .p_3()
                            .border_1()
                            .border_color(rgb(crate::ui_theme::palette(cx).border))
                            .rounded(px(4.))
                            .font_family(family.clone())
                            .text_size(px(size as f32))
                            .child(if editor {
                                "fn main() { println!(\"Hello, Plico!\"); }  // 代码预览"
                            } else {
                                "Plico · Projects · Settings · 项目与设置"
                            }),
                    )
                    .child(
                        Button::new("restore-font")
                            .self_start()
                            .label(t("Restore Defaults"))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(d) = &mut s.settings_draft {
                                    let defaults = crate::ui_font::Preferences::default();
                                    if editor {
                                        d.fonts.editor_family = defaults.editor_family;
                                        d.fonts.editor_size = defaults.editor_size;
                                    } else {
                                        d.fonts.ui_family = defaults.ui_family;
                                        d.fonts.ui_size = defaults.ui_size;
                                    }
                                }
                                cx.notify();
                            })),
                    )
            }
            Page::EditorTabs => content
                .child(
                    gpui_kit::component::checkbox::Checkbox::new("file-preview-setting")
                        .label(t("Enable preview tab"))
                        .checked(draft.file_preview)
                        .on_click(cx.listener(|s, checked, _, cx| {
                            if let Some(d) = &mut s.settings_draft {
                                d.file_preview = *checked;
                            }
                            cx.notify();
                        })),
                )
                .child(div().text_color(rgb(crate::ui_theme::palette(cx).muted)).child(t(
                    "Select a file to preview it. Double-click or press Enter to keep it open.",
                ))),
            Page::Git => {
                if let Some(git) = &draft.git {
                    content.child(git.clone())
                } else if draft.loading {
                    content.child(t("Loading settings…"))
                } else {
                    content.child(t(if self.welcome {
                        "Open a repository to configure Git"
                    } else {
                        "Git settings are unavailable during an operation"
                    }))
                }
            }
            Page::GitHub => content.child(draft.github.clone()),
            Page::GitLab => content.child(draft.gitlab.clone()),
            Page::Language => content.child(
                v_flex().gap_3().children(
                    [
                        ("language-system", Language::System, t("Follow system")),
                        ("language-chinese", Language::Chinese, "中文"),
                        ("language-english", Language::English, "English"),
                    ]
                    .into_iter()
                    .map(|(id, language, label)| {
                        gpui_kit::component::radio::Radio::new(id)
                            .label(label)
                            .checked(draft.language == language)
                            .on_change(cx.listener(move |s, _, _, cx| {
                                if let Some(d) = &mut s.settings_draft {
                                    d.language = language;
                                }
                                cx.notify();
                            }))
                    }),
                ),
            ),
        };
        v_flex()
            .size_full()
            .bg(rgb(crate::ui_theme::palette(cx).panel))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .when(!single_column, |v| {
                        v.child(navigation)
                            .child(div().w(px(1.)).bg(rgb(palette.border)))
                    })
                    .child(
                        div()
                            .id(("settings-content", draft.section as usize))
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(content),
                    ),
            )
            .when_some(draft.error.clone(), |v, error| {
                v.child(
                    div()
                        .px_4()
                        .text_color(rgb(crate::ui_theme::palette(cx).error))
                        .child(error),
                )
            })
            .child(
                h_flex()
                    .h(if tiny { px(34.) } else { px(50.) })
                    .flex_shrink_0()
                    .px(if tiny { px(3.) } else { px(16.) })
                    .gap(if tiny { px(3.) } else { px(12.) })
                    .items_center()
                    .justify_end()
                    .border_t_1()
                    .border_color(rgb(crate::ui_theme::palette(cx).border))
                    .child(
                        Button::new("settings-ok")
                            .primary()
                            .when(!tiny, |button| button.min_w(px(72.)))
                            .when(tiny, |button| button.px_1())
                            .h(px(28.))
                            .label(t("OK"))
                            .disabled(draft.loading || self.operation.busy())
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.apply_settings(true, w, cx);
                                if !s.settings_open {
                                    w.close_dialog(cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("close-settings")
                            .when(!tiny, |button| button.min_w(px(72.)))
                            .when(tiny, |button| button.px_1())
                            .h(px(28.))
                            .label(t("Cancel"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.close_settings(cx);
                                w.close_dialog(cx);
                            })),
                    )
                    .child(
                        Button::new("settings-apply")
                            .when(!tiny, |button| button.min_w(px(72.)))
                            .when(tiny, |button| button.px_1())
                            .h(px(28.))
                            .label(t("Apply"))
                            .disabled(!modified || draft.loading || self.operation.busy())
                            .on_click(cx.listener(|s, _, w, cx| s.apply_settings(false, w, cx))),
                    ),
            )
    }
}
