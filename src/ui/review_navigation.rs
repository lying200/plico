use super::*;
use gpui_kit::component::input::Position;
use std::collections::VecDeque;

const LIMIT: usize = 64;

#[derive(Clone)]
pub(super) enum Place {
    File {
        root: PathBuf,
        path: PathBuf,
        position: Position,
    },
    Diff {
        target: diff_target::Target,
        chain: diff_target::Chain,
        original: bool,
        line: usize,
        preview: bool,
    },
}

impl Place {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::File {
                    root,
                    path,
                    position,
                },
                Self::File {
                    root: r,
                    path: p,
                    position: pos,
                },
            ) => root == r && path == p && position == pos,
            (
                Self::Diff {
                    target,
                    original,
                    line,
                    preview,
                    ..
                },
                Self::Diff {
                    target: t,
                    original: o,
                    line: l,
                    preview: p,
                    ..
                },
            ) => target.identity() == t.identity() && original == o && line == l && preview == p,
            _ => false,
        }
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    extern crate gpui_kit as gpui;

    use super::*;
    use core::prelude::v1::test;
    use gpui::component::Root;

    fn file(path: &str, line: u32) -> Place {
        Place::File {
            root: PathBuf::from("fixture"),
            path: path.into(),
            position: Position::new(line, 0),
        }
    }

    #[test]
    fn same_place_preserves_forward_and_new_jump_truncates_it() {
        let mut history = History::default();
        history.record(Some(file("a", 1)), Some(file("a", 4)));
        assert_eq!(history.back.len(), 1);
        push(&mut history.forward, file("b", 2));
        history.record(Some(file("a", 4)), Some(file("a", 4)));
        assert_eq!(history.forward.len(), 1);
        history.record(Some(file("a", 4)), Some(file("a", 8)));
        assert!(history.forward.is_empty());
        assert!(history.back.pop_back().unwrap().same(&file("a", 4)));
        for i in 0..100 {
            history.record(Some(file("a", i)), Some(file("a", i + 1)));
        }
        assert_eq!(history.back.len(), LIMIT);
        assert!(history.back.front().unwrap().same(&file("a", 36)));
    }

    #[gpui::test]
    fn an_open_working_diff_can_be_a_definition_departure(cx: &mut gpui::TestAppContext) {
        let change = plico::git::Change {
            path: "main.rs".into(),
            old_path: None,
            status: "M".into(),
            area: Area::Unstaged,
        };
        let target =
            diff_target::Target::new(Repository::new("fixture"), None, change.clone()).unwrap();
        let chain = diff_target::Chain::new(&target, &[change]).unwrap();
        let tab = DiffTab::new(target.clone(), chain);
        cx.update(|cx| {
            assert!(Review::diff_review_place(&tab, true, cx).is_none());
            let Some(Place::Diff { mut chain, .. }) = Review::diff_review_place(&tab, false, cx)
            else {
                panic!("missing working tab");
            };
            assert_eq!(chain.select(0).unwrap().identity(), target.identity());
        });
    }

    #[gpui::test]
    fn review_shortcuts_restore_commit_diff_and_source_locations(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-review-nav-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
            let result = command.current_dir(&root).args(args).output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-q"]);
        let remote = root.with_extension("git");
        let remote = remote.to_str().unwrap();
        git(&["init", "--bare", "-q", remote]);
        git(&["remote", "add", "origin", remote]);
        let before = (0..80).map(|i| format!("Line {i}\n")).collect::<String>();
        std::fs::write(root.join("a.txt"), &before).unwrap();
        std::fs::write(root.join("b.txt"), &before).unwrap();
        git(&["add", "a.txt", "b.txt"]);
        for message in ["Initial", "Review"] {
            if message == "Review" {
                std::fs::write(
                    root.join("a.txt"),
                    before
                        .replace("Line 20\n", "Change 20\n")
                        .replace("Line 50\n", "Change 50\n"),
                )
                .unwrap();
                git(&["add", "a.txt"]);
            }
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                message,
            ]);
        }
        let repo = Repository::new(&root);
        let commit = repo
            .snapshot_at(None, 0, 10, None, &Cancel::default())
            .unwrap()
            .commits
            .remove(0);
        let change = git::Change {
            area: Area::Commit,
            path: "a.txt".into(),
            old_path: None,
            status: "M".into(),
        };
        let target = diff_target::Target::new(repo.clone(), Some(commit), change.clone()).unwrap();
        let chain = diff_target::Chain::new(&target, &[change]).unwrap();
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(root.clone(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        let review = review.unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            review.update(cx, |s, cx| {
                let tab = cx.new(|_| DiffTab::new(target.clone(), chain));
                s.insert_editor_tab(tab.entity_id());
                s.tabs.push(tab);
                s.activate_diff_tab(0, window, cx);
                s.tabs[0].update(cx, |tab, cx| tab.restore_navigation_position(false, 50, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("f4");
        cx.run_until_parked();
        let assert_file = |path: &str, line| Place::File {
            root: root.clone(),
            path: path.into(),
            position: Position::new(line, 0),
        };
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)));
            assert!(s.can_review_navigate(false));
        });
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.navigate_project_file(root.clone(), "b.txt".into(), Some(40), true, w, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            review.update(cx, |s, cx| {
                assert_eq!(s.review_history.back.len(), 2);
                s.refresh(false, cx);
            });
        });
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert_eq!(s.review_history.back.len(), 2);
            assert!(s.review_place(cx).unwrap().same(&assert_file("b.txt", 40)));
        });
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        cx.update(|w, cx| assert!(w.has_active_dialog(cx)));
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("b.txt", 40)));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // A new jump supersedes the metadata check without consuming Back.
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.review_navigate(false, w, cx);
                assert_eq!(s.review_history.back.len(), 2);
                let pending = s.source_token.clone();
                assert!(!pending.cancelled());
                s.navigate_project_file(root.clone(), "b.txt".into(), Some(40), true, w, cx);
                assert!(pending.cancelled());
            });
        });
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("b.txt", 40)));
            assert_eq!(s.review_history.back.len(), 2);
        });
        let side = |cx: &mut gpui::VisualTestContext, direction| {
            let button = MouseButton::Navigate(direction);
            let point = gpui::point(px(300.), px(300.));
            cx.simulate_mouse_down(point, button, Default::default());
            cx.simulate_mouse_up(point, button, Default::default());
        };
        side(cx, NavigationDirection::Back);
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)))
        });
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(matches!(s.review_place(cx), Some(Place::Diff { target: actual, original: false, line: 50, .. }) if actual.identity() == target.identity()));
            assert!(!s.can_review_navigate(false));
        });
        cx.simulate_keystrokes("ctrl-alt-right");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)))
        });
        side(cx, NavigationDirection::Forward);
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("b.txt", 40)));
            assert!(!s.can_review_navigate(true));
        });
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.navigate_project_file(root.clone(), "b.txt".into(), Some(12), true, w, cx)
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("b.txt", 40)))
        });
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.navigate_project_file(root.clone(), "a.txt".into(), Some(20), true, w, cx)
            });
        });
        cx.run_until_parked();
        std::fs::remove_file(root.join("b.txt")).unwrap();
        side(cx, NavigationDirection::Back);
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)));
            assert!(s.can_review_navigate(true));
        });
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.activate_diff_tab(0, w, cx);
                s.tabs[0].update(cx, |tab, cx| tab.restore_navigation_position(false, 50, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.jump_to_source(w, cx);
                let pending = s.source_token.clone();
                assert!(!pending.cancelled());
                s.navigate_project_file(root.clone(), "a.txt".into(), Some(10), true, w, cx);
                assert!(pending.cancelled());
            });
        });
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 10)));
        });

        // The Log's embedded Diff must be a departure even though it has no
        // editor tab of its own. Leave an unrelated source in history.
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.review_history = History::default();
                push(&mut s.review_history.back, assert_file("a.txt", 10));
                s.leave_diff_tab(cx);
                s.bottom_preview = true;
                s.select_commit(0, cx);
                let _ = s.render(w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                let _ = s.render(w, cx);
                let preview = s.local_preview.as_ref().unwrap();
                preview.update(cx, |tab, cx| {
                    tab.restore_navigation_position(false, 50, cx);
                    tab.focus_viewer(w, cx);
                });
            });
            let _ = w.draw(cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("f4");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)));
            assert_eq!(s.review_history.back.len(), 2);
        });
        review.update(cx, |s, cx| s.refresh(false, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.editor_tabs.active().is_none());
            assert!(matches!(s.review_place(cx), Some(Place::Diff { target: actual, preview: true, original: false, line: 50, .. }) if actual.identity() == target.identity()));
            assert_eq!(s.review_history.back.len(), 1);
        });
        cx.simulate_keystrokes("ctrl-alt-right");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.review_place(cx).unwrap().same(&assert_file("a.txt", 50)));
        });

        // The original commit is still present but a different one was selected.
        review.update(cx, |s, cx| s.select_commit(1, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.editor_tabs.active().is_none());
            assert!(matches!(s.review_place(cx), Some(Place::Diff { target: actual, preview: true, original: false, line: 50, .. }) if actual.identity() == target.identity()));
        });
        cx.simulate_keystrokes("ctrl-alt-right");
        cx.run_until_parked();
        review.update(cx, |s, cx| assert!(s.set_bottom_preview(false, cx)));
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.editor_tabs.active().is_none());
            assert!(!s.bottom_preview);
            assert!(s.local_preview.is_none());
            assert_eq!(
                s.log_preview_target(cx).unwrap().0.identity(),
                target.identity()
            );
        });

        let other = root.with_extension("other");
        std::fs::create_dir(&other).unwrap();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| s.open_repository(other, w, cx));
        });
        review.read_with(cx, |s, _| {
            assert!(!s.can_review_navigate(false));
            assert!(!s.can_review_navigate(true));
        });
    }
}

#[derive(Default)]
pub(super) struct History {
    back: VecDeque<Place>,
    forward: VecDeque<Place>,
    pending_preview: Option<(Place, log_query::Stamp)>,
}

fn push(stack: &mut VecDeque<Place>, place: Place) {
    if stack.back().is_some_and(|last| last.same(&place)) {
        return;
    }
    if stack.len() == LIMIT {
        stack.pop_front();
    }
    stack.push_back(place);
}

impl History {
    fn record(&mut self, from: Option<Place>, to: Option<Place>) {
        let Some(to) = to else { return };
        if let Some(from) = from {
            if from.same(&to) {
                return;
            }
            push(&mut self.back, from);
        }
        self.forward.clear();
    }
}

impl Review {
    pub(super) fn review_place(&self, cx: &App) -> Option<Place> {
        if let Some(tab) = self.active_file_index().and_then(|i| self.file_tabs.get(i)) {
            let tab = tab.read(cx);
            if !tab.history {
                return Some(Place::File {
                    root: tab.root().to_path_buf(),
                    path: tab.path.clone(),
                    position: tab.navigation_position(cx),
                });
            }
        }
        if let Some(tab) = self.active_diff_index().and_then(|i| self.tabs.get(i)) {
            return Self::diff_review_place(tab.read(cx), false, cx);
        }
        if !self.bottom_preview
            || self.editor_tabs.active().is_some()
            || self.local
            || self.stash_open
            || self.uses_local_changes_preview()
        {
            return None;
        }
        if let Some((place @ Place::Diff { target, .. }, stamp)) =
            &self.review_history.pending_preview
            && self.log_query.is_current(*stamp)
            && (self.log_details_loading()
                || self
                    .log_preview_target(cx)
                    .is_some_and(|(selected, _)| selected.identity() == target.identity()))
        {
            return Some(place.clone());
        }
        let preview = self.local_preview.as_ref()?.read(cx);
        let (target, _) = self.log_preview_target(cx)?;
        // An old viewer can still be mounted while another commit is loading.
        // Only the currently selected single-commit preview is a departure.
        if preview.target.identity() != target.identity() || target.identity().revision.is_none() {
            return None;
        }
        Self::diff_review_place(preview, true, cx)
    }

    fn diff_review_place(tab: &DiffTab, preview: bool, cx: &App) -> Option<Place> {
        if tab.stash_origin.is_some() || (preview && tab.target.identity().area != Area::Commit) {
            return None;
        }
        let (original, line) = tab.navigation_position(cx);
        Some(Place::Diff {
            target: tab.target.clone(),
            chain: tab.navigation_chain(),
            original,
            line,
            preview,
        })
    }

    pub(super) fn cancel_review_preview_restore(&mut self) {
        self.review_history.pending_preview = None;
    }

    /// Restore only a commit that is already present in the current Log query.
    /// The existing details loader and preview construction retain ownership
    /// of their asynchronous requests and visibility.
    fn return_to_log_preview(
        &mut self,
        target: &diff_target::Target,
        chain: &diff_target::Chain,
        original: bool,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let identity = target.identity();
        let ids = self.commit_ids();
        let Some(index) = ids.iter().position(|id| {
            id.root.as_ref() == &identity.repository && Some(&id.hash) == identity.revision.as_ref()
        }) else {
            return false;
        };
        if self.log_query.blocks_selection() {
            return false;
        }
        let preferred = (identity.repository.clone(), target.change().clone());
        let same_commit = !self.local && self.selected == Some(index);
        let file = same_commit
            .then(|| {
                self.files.iter().enumerate().find_map(|(i, change)| {
                    (self.file_root(i).as_ref() == Some(&preferred.0)
                        && plico::preview_selection::matches(change, &preferred.1))
                    .then_some(i)
                })
            })
            .flatten();

        self.leave_diff_tab(cx);
        self.activate_log_preview();
        self.local = false;
        self.stash_open = false;
        if let Some(file) = file {
            if self.selected_file != Some(file) {
                self.load_file(file, cx);
            }
        } else {
            self.log_selection.select(&ids, index, false, false);
            self.select_commit_with_file(index, Some(preferred), cx);
            self.history_scroll
                .scroll_to_item(index, ScrollStrategy::Top);
        }
        self.history_focus.focus(window, cx);
        if self.bottom_preview {
            self.review_history.pending_preview = Some((
                Place::Diff {
                    target: target.clone(),
                    chain: chain.clone(),
                    original,
                    line,
                    preview: true,
                },
                self.log_query.stamp(),
            ));
        }
        true
    }

    pub(super) fn restore_pending_review_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((place, stamp)) = self.review_history.pending_preview.as_ref() else {
            return;
        };
        if !self.bottom_preview || !self.log_query.is_current(*stamp) {
            self.cancel_review_preview_restore();
            return;
        }
        let Place::Diff {
            target,
            original,
            line,
            ..
        } = place
        else {
            return;
        };
        let preview = self
            .local_preview
            .as_ref()
            .filter(|preview| preview.read(cx).target.identity() == target.identity());
        if let Some(preview) = preview {
            preview.update(cx, |tab, cx| {
                tab.restore_navigation_position(*original, *line, cx);
            });
            if self.history_focus.is_focused(window) {
                preview.update(cx, |tab, cx| tab.focus_viewer(window, cx));
            }
            self.cancel_review_preview_restore();
        } else if !self.log_details_loading() {
            self.cancel_review_preview_restore();
        }
    }

    // All file searches, source jumps and explicit project-file opens enter here.
    // Resolve the destination before recording the departure, including same-file jumps.
    pub(super) fn navigate_project_file(
        &mut self,
        root: PathBuf,
        path: PathBuf,
        line: Option<usize>,
        search: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.review_place(cx);
        self.navigate_project_file_from(from, root, path, line, search, window, cx);
    }

    // The F4 background request captures the departure when issued, and calls
    // this only after its generation and project have been revalidated.
    pub(super) fn navigate_project_file_from(
        &mut self,
        from: Option<Place>,
        root: PathBuf,
        path: PathBuf,
        line: Option<usize>,
        search: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source_token.cancel();
        self.source_generation += 1;
        self.open_project_file_unrecorded(root, path, false, window, cx);
        if let Some(line) = line
            && let Some(tab) = self.active_file_index().and_then(|i| self.file_tabs.get(i))
        {
            tab.update(cx, |tab, cx| {
                if search {
                    tab.open_search_hit(line, cx);
                } else {
                    tab.jump_to_line(line, cx);
                }
            });
        }
        self.record_review_navigation(from, cx);
    }
    pub(super) fn record_review_navigation(&mut self, from: Option<Place>, cx: &mut Context<Self>) {
        let to = self.review_place(cx);
        self.review_history.record(from, to);
        cx.notify();
    }

    pub(super) fn can_review_navigate(&self, forward: bool) -> bool {
        !self.operation.busy()
            && !self.settings_open
            && !self.welcome
            && if forward {
                !self.review_history.forward.is_empty()
            } else {
                !self.review_history.back.is_empty()
            }
    }

    pub(super) fn can_review_navigate_in(
        &self,
        forward: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.can_review_navigate(forward)
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx)
            && !self
                .filter_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            && !self
                .branch_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    pub(super) fn review_navigate(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_review_navigation(forward, None, window, cx);
    }

    fn resume_review_navigation(
        &mut self,
        forward: bool,
        checked: Option<(Place, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_review_navigate_in(forward, window, cx) {
            return;
        }
        if checked.is_none() {
            self.source_token.cancel();
            self.source_token = Cancel::default();
            self.source_generation += 1;
            self.source_task = Task::ready(());
        }
        let current = self.review_place(cx);
        let destination = loop {
            let stack = if forward {
                &mut self.review_history.forward
            } else {
                &mut self.review_history.back
            };
            let Some(place) = stack.pop_back() else {
                cx.notify();
                return;
            };
            if current.as_ref().is_some_and(|p| p.same(&place)) {
                continue;
            }
            let root = match &place {
                Place::File { root, .. } => root,
                Place::Diff { target, .. } => &target.identity().repository,
            };
            if root != &self.repo.path
                && !self
                    .project_roots
                    .read(cx)
                    .observation_roots()
                    .iter()
                    .any(|repo| &repo.path == root)
            {
                continue;
            }
            if let Place::File { root, path, .. } = &place {
                let pending_document = self.documents.get(root, path).is_some_and(|document| {
                    let document = document.read(cx);
                    document.edited || document.pending(cx)
                });
                if pending_document {
                    break place;
                }
                if let Some((_, exists)) = checked.as_ref().filter(|(p, _)| p.same(&place)) {
                    if *exists {
                        break place;
                    }
                    continue;
                }
                // UNC and WSL metadata may block. Keep Back/Forward intact until
                // the same source request resumes at the same editor position.
                let file = root.join(path);
                stack.push_back(place.clone());
                let generation = self.source_generation;
                let token = self.source_token.clone();
                self.source_task = cx.spawn_in(window, async move |this, wx| {
                    let exists = wx
                        .background_spawn(async move { !token.cancelled() && file.is_file() })
                        .await;
                    let _ = this.update_in(wx, |s, w, cx| {
                        if s.source_generation != generation {
                            return;
                        }
                        match (current, s.review_place(cx)) {
                            (None, None) => {}
                            (Some(old), Some(now)) if old.same(&now) => {}
                            _ => return,
                        }
                        s.resume_review_navigation(forward, Some((place, exists)), w, cx);
                    });
                });
                return;
            }
            break place;
        };
        if let Some(current) = current {
            push(
                if forward {
                    &mut self.review_history.back
                } else {
                    &mut self.review_history.forward
                },
                current,
            );
        }
        match destination {
            Place::File {
                root,
                path,
                position,
            } => {
                self.open_project_file_unrecorded(root, path, false, window, cx);
                if let Some(tab) = self.active_file_index().and_then(|i| self.file_tabs.get(i)) {
                    tab.update(cx, |tab, cx| tab.jump_to_position(position, cx));
                }
            }
            Place::Diff {
                target,
                chain,
                original,
                line,
                preview,
            } => {
                if preview
                    && self.return_to_log_preview(&target, &chain, original, line, window, cx)
                {
                    cx.notify();
                    return;
                }
                let index = self
                    .tabs
                    .iter()
                    .position(|tab| tab.read(cx).target.identity() == target.identity())
                    .unwrap_or_else(|| {
                        let tab = cx.new(|_| {
                            let mut tab = DiffTab::new(target, chain);
                            tab.documents = self.documents.clone();
                            tab
                        });
                        self.subscribe_diff_navigation(&tab, cx);
                        cx.observe(&tab, |_, _, cx| cx.notify()).detach();
                        self.insert_editor_tab(tab.entity_id());
                        self.tabs.push(tab);
                        self.tabs.len() - 1
                    });
                if self.active_diff_index() != Some(index) {
                    self.activate_diff_tab(index, window, cx);
                }
                self.tabs[index].update(cx, |tab, cx| {
                    tab.restore_navigation_position(original, line, cx)
                });
            }
        }
        cx.notify();
    }
}
