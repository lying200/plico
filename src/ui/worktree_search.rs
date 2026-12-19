use super::*;
use gpui_kit::component::input::{Enter, MoveDown, MoveUp};
use plico::worktree_search::{self as scanner, Hit, Results};

pub(super) struct Panel {
    owner: WeakEntity<Review>,
    root: PathBuf,
    query: Entity<InputState>,
    exclude: Entity<InputState>,
    token: Cancel,
    task: Task<()>,
    loading: bool,
    error: Option<String>,
    results: Results,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.token.cancel()
    }
}

impl Panel {
    fn stop(&mut self) {
        self.token.cancel();
        self.task = Task::ready(());
    }
    fn update_query(&mut self, cx: &mut Context<Self>) {
        self.stop();
        self.results = Results::default();
        self.error = None;
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        let text = self.query.read(cx).value();
        self.loading = !text.is_empty();
        cx.notify();
        if !self.loading {
            return;
        }
        let exclude = self.exclude.read(cx).value();
        let root = self.root.clone();
        self.token = Cancel::default();
        let token = self.token.clone();
        self.task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let worker = token.clone();
            let result = cx
                .background_spawn(async move { scanner::search(&root, &text, &exclude, &worker) })
                .await;
            let _ = this.update(cx, |s, cx| s.complete(&token, result, cx));
        });
    }
    fn complete(
        &mut self,
        token: &Cancel,
        result: Result<Results, String>,
        cx: &mut Context<Self>,
    ) {
        if token.cancelled() {
            return;
        }
        self.loading = false;
        match result {
            Ok(results) => self.results = results,
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }
    fn select(&mut self, down: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let count = self.results.hits.len();
        if count == 0 {
            return;
        }
        self.selected = (self.selected + if down { 1 } else { count - 1 }) % count;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }
    fn open(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.results.hits.get(index) else {
            return;
        };
        let path = hit.path.clone();
        let line = hit.line;
        self.stop();
        w.close_dialog(cx);
        let _ = self.owner.update(cx, |s, cx| {
            s.search_panel = None;
            if s.repo.path != self.root {
                return;
            }
            s.source_token.cancel();
            s.source_generation += 1;
            s.open_project_file_in(self.root.clone(), path, false, w, cx);
            if let Some(tab) = s.active_file_index().and_then(|i| s.file_tabs.get(i)) {
                tab.update(cx, |tab, cx| tab.open_search_hit(line, cx));
            }
        });
    }
    fn status(&self, cx: &App) -> String {
        if self.loading {
            return t("Search in progress…").into();
        }
        if let Some(error) = &self.error {
            return match error.as_str() {
                scanner::INVALID_INPUT => t(scanner::INVALID_INPUT).into(),
                scanner::WSL_FAILED => t(scanner::WSL_FAILED).into(),
                scanner::WSL_TIMEOUT => t(scanner::WSL_TIMEOUT).into(),
                scanner::WSL_PATH => t(scanner::WSL_PATH).into(),
                _ => error.clone(),
            };
        }
        if self.query.read(cx).value().is_empty() {
            return String::new();
        }
        let mut status = if self.results.truncated {
            t("First 500 lines only").into()
        } else if self.results.hits.is_empty() {
            t("No matches found").into()
        } else {
            format!("{}  {}", t("Matching lines"), self.results.hits.len())
        };
        if self.results.skipped > 0 {
            status.push_str(&format!(
                "   ·   {}  {}",
                t("Skipped due to errors or depth limit"),
                self.results.skipped
            ));
        }
        status
    }
}

fn highlighted(hit: &Hit) -> StyledText {
    StyledText::new(hit.text.clone()).with_highlights([(
        hit.matched.clone(),
        HighlightStyle {
            background_color: Some(rgb(0xe1ad50).into()),
            color: Some(rgb(0x191a1c).into()),
            ..Default::default()
        },
    )])
}

impl Render for Panel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::ui_theme::palette(cx);
        let height = (w.viewport_size().height.as_f32() - 320.).clamp(90., 330.);
        v_flex()
            .w_full()
            .gap_2()
            .capture_action(cx.listener(|s, _: &MoveDown, _, cx| s.select(true, cx)))
            .capture_action(cx.listener(|s, _: &MoveUp, _, cx| s.select(false, cx)))
            .capture_action(cx.listener(|s, _: &Enter, w, cx| {
                cx.stop_propagation();
                s.open(s.selected, w, cx);
            }))
            .child(
                h_flex()
                    .pr_8()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t("Find in Files")),
                    )
                    .child(div().text_color(rgb(palette.muted)).child(t("Exclude")))
                    .child(
                        div()
                            .w(px(225.))
                            .child(Input::new(&self.exclude).small().cleanable(true)),
                    ),
            )
            .child(Input::new(&self.query).cleanable(true))
            .child(
                div()
                    .h(px(22.))
                    .text_sm()
                    .truncate()
                    .text_color(rgb(if self.error.is_some() {
                        palette.error
                    } else {
                        palette.muted
                    }))
                    .child(self.status(cx)),
            )
            .child(
                uniform_list(
                    "worktree-results",
                    self.results.hits.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let hit = &s.results.hits[i];
                                let first = i == 0 || s.results.hits[i - 1].path != hit.path;
                                h_flex()
                                    .id(("search-hit", i))
                                    .w_full()
                                    .h(px(28.))
                                    .rounded(px(4.))
                                    .px_2()
                                    .gap_2()
                                    .cursor_pointer()
                                    .when(i == s.selected, |row| row.bg(rgb(palette.selection)))
                                    .when(i != s.selected, |row| {
                                        row.hover(|v| v.bg(rgb(palette.hover)))
                                    })
                                    .child(
                                        div()
                                            .w(px(46.))
                                            .text_right()
                                            .child((hit.line + 1).to_string()),
                                    )
                                    .child(
                                        div().flex_1().min_w_0().truncate().child(highlighted(hit)),
                                    )
                                    .when(first, |row| {
                                        row.child(
                                            div()
                                                .max_w(relative(0.46))
                                                .truncate()
                                                .text_sm()
                                                .when(i != s.selected, |v| {
                                                    v.text_color(rgb(palette.muted))
                                                })
                                                .child(hit.path.display().to_string()),
                                        )
                                    })
                                    .on_click(cx.listener(move |s, _, w, cx| s.open(i, w, cx)))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px(height))
                .track_scroll(&self.scroll),
            )
            .child(
                v_flex()
                    .border_t_1()
                    .border_color(rgb(palette.popup_border))
                    .pt_2()
                    .gap_1()
                    .h(px(90.))
                    .overflow_hidden()
                    .when_some(self.results.hits.get(self.selected), |pane, hit| {
                        pane.child(
                            div()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(format!("{}:{}", hit.path.display(), hit.line + 1)),
                        )
                        .child(
                            div()
                                .bg(rgb(palette.panel))
                                .p_2()
                                .whitespace_normal()
                                .child(highlighted(hit)),
                        )
                    }),
            )
    }
}

impl Review {
    pub(super) fn close_worktree_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.search_panel.take().and_then(|p| p.upgrade()) {
            panel.update(cx, |s, _| s.stop());
            w.close_dialog(cx);
        }
    }
    pub(super) fn find_in_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || self.settings_open || w.has_active_dialog(cx) {
            return;
        }
        self.dismiss_repository_menu(cx);
        let owner = cx.entity().downgrade();
        let panel = cx.new(|cx| {
            let query =
                cx.new(|cx| InputState::new(w, cx).placeholder(t("Search working tree on disk")));
            let exclude =
                cx.new(|cx| InputState::new(w, cx).placeholder(t("e.g. generated, *.map")));
            for field in [&query, &exclude] {
                cx.subscribe(field, |s: &mut Panel, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        s.update_query(cx)
                    }
                })
                .detach();
            }
            Panel {
                owner,
                root: self.repo.path.clone(),
                query,
                exclude,
                token: Cancel::default(),
                task: Task::ready(()),
                loading: false,
                error: None,
                results: Results::default(),
                selected: 0,
                scroll: UniformListScrollHandle::new(),
            }
        });
        let focus = panel.read(cx).query.read(cx).focus_handle(cx);
        self.search_panel = Some(panel.downgrade());
        w.open_dialog(cx, move |dialog, _, _| {
            let close = panel.clone();
            dialog
                .centered(true)
                .w(px(740.))
                .child(panel.clone())
                .on_close(move |_, _, cx| {
                    close.update(cx, |s, _| s.stop());
                })
        });
        focus.focus(w, cx);
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    use gpui::component::Root;
    use std::{fs, time::Duration};

    #[gpui::test]
    fn local_find_empty_query_and_repository_change(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-search-switch-{}", std::process::id()));
        fs::create_dir_all(root.join("other")).unwrap();
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            review = Some(view.clone());
            Root::new(view, w, cx)
        });
        let review = review.unwrap();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.welcome = false;
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-f");
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            assert!(
                review
                    .read(cx)
                    .filter_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            );
        });
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.simulate_input("x");
        let pending = panel.read_with(cx, |s, _| s.token.clone());
        cx.simulate_keystrokes("backspace");
        panel.read_with(cx, |s, _| {
            assert!(pending.cancelled() && !s.loading && s.results.hits.is_empty())
        });
        cx.simulate_input("pending");
        let pending = panel.read_with(cx, |s, _| s.token.clone());
        cx.update(|w, cx| {
            review.update(cx, |s, cx| s.open_repository(root.join("other"), w, cx));
            assert!(!w.has_active_dialog(cx));
        });
        assert!(pending.cancelled());
        cx.run_until_parked();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn shortcut_replaces_requests_and_reuses_dirty_editor(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-search-view-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("demo.txt"), "one\nneedle\nthree\nneedle\n").unwrap();
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        let review = review.unwrap();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.welcome = false;
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.update(|w, cx| assert!(panel.read(cx).query.read(cx).focus_handle(cx).is_focused(w)));
        cx.simulate_input("nee");
        let old = panel.read_with(cx, |p, _| p.token.clone());
        cx.simulate_input("dle");
        panel.update(cx, |p, cx| {
            assert!(old.cancelled());
            p.complete(&old, Err("late".into()), cx);
            assert!(p.loading && p.error.is_none());
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        panel.update(cx, |p, cx| {
            p.complete(&old, Ok(Results::default()), cx);
            assert_eq!(p.results.hits.len(), 2);
        });
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            let _ = w.draw(cx);
        });
        let editor = review.read_with(cx, |s, cx| {
            let doc = s
                .documents
                .get(&root, std::path::Path::new("demo.txt"))
                .unwrap();
            doc.read(cx).editor.clone()
        });
        editor.read_with(cx, |s, _| assert_eq!(s.cursor_position().line, 3));
        cx.simulate_input("draft ");
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        cx.simulate_input("needle");
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
        });
        review.read_with(cx, |s, cx| {
            assert_eq!(s.file_tabs.len(), 1);
            assert!(s.file_tabs[0].read(cx).dirty(cx));
            assert!(editor.read(cx).text().to_string().contains("draft "));
            assert_eq!(editor.read(cx).cursor_position().line, 1);
        });
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        cx.simulate_input("abc");
        let pending = review.read_with(cx, |s, cx| {
            s.search_panel
                .as_ref()
                .unwrap()
                .upgrade()
                .unwrap()
                .read(cx)
                .token
                .clone()
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(pending.cancelled());
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        fs::remove_dir_all(root).unwrap();
    }
}
