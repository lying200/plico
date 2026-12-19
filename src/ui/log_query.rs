//! Owns the main Log's history, details and navigation jobs.
//! Presentation and Git queries stay with their callers; request lifetime does not.
use gpui_kit::Task;
use plico::git::Cancel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp(u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    History,
    Details,
    Navigation,
}

struct Job {
    stamp: Stamp,
    kind: Kind,
    token: Cancel,
    task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

pub(super) struct Query {
    stamp: Stamp,
    active: Option<Job>,
    // The displayed rows remain addressable while a replacement page is read.
    // Only details of those rows may run concurrently with the refresh.
    refresh: Option<Job>,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            stamp: Stamp(0),
            active: None,
            refresh: None,
        }
    }
}
impl Query {
    pub fn begin_history(&mut self, preserve_rows: bool) -> (Stamp, Cancel) {
        // A watcher can replace an in-flight filter or page request. Its
        // previous page still belongs to the old query until publication.
        let preserve_rows = preserve_rows && !self.blocks_selection();
        let request = self.begin(Kind::History);
        if preserve_rows {
            self.refresh = self.active.take();
        }
        request
    }
    pub fn begin(&mut self, kind: Kind) -> (Stamp, Cancel) {
        if kind != Kind::Details {
            self.refresh = None;
        }
        self.replace_active();
        let token = Cancel::default();
        self.active = Some(Job {
            stamp: self.stamp,
            kind,
            token: token.clone(),
            task: Task::ready(()),
        });
        (self.stamp, token)
    }
    fn replace_active(&mut self) {
        self.active = None;
        self.stamp = Stamp(
            self.stamp
                .0
                .checked_add(1)
                .expect("Log request identity exhausted"),
        );
    }
    pub fn cancel(&mut self) {
        self.refresh = None;
        self.replace_active();
    }
    pub fn track(&mut self, stamp: Stamp, task: Task<()>) {
        if let Some(job) = self
            .active
            .iter_mut()
            .chain(self.refresh.iter_mut())
            .find(|job| job.stamp == stamp)
        {
            job.task = task;
        }
    }
    /// A late completion must never dismiss another job's feedback.
    pub fn finish(&mut self, stamp: Stamp) -> bool {
        for slot in [&mut self.active, &mut self.refresh] {
            if slot.as_ref().is_some_and(|job| job.stamp == stamp) {
                *slot = None;
                return true;
            }
        }
        false
    }
    /// Remains current after completion, for menus tied to the displayed result.
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }
    pub fn is_current(&self, stamp: Stamp) -> bool {
        self.stamp == stamp
    }
    pub fn blocks_selection(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| job.kind == Kind::History)
    }
    pub fn history_loading(&self) -> bool {
        self.refresh.is_some() || self.blocks_selection()
    }
    pub fn foreground_loading(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| job.kind != Kind::Navigation)
    }
    pub fn running(&self) -> bool {
        self.active.is_some() || self.refresh.is_some()
    }
    /// Navigation retains the existing comparison and has its own progress text.
    pub fn busy(&self) -> bool {
        self.refresh.is_some() || self.foreground_loading()
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    use super::*;
    #[test]
    fn browsing_changes_details_without_losing_the_refresh() {
        let mut query = Query::default();
        let (history, reading) = query.begin_history(true);
        assert!(!query.blocks_selection());
        let (first, superseded) = query.begin(Kind::Details);
        let (latest, current) = query.begin(Kind::Details);
        assert!(superseded.cancelled());
        assert!(!reading.cancelled());
        assert!(!query.finish(first));
        assert!(query.finish(history));
        assert!(!current.cancelled());
        assert!(query.foreground_loading());
        assert!(query.finish(latest));
        assert!(!query.running());
        let (history, reading) = query.begin_history(true);
        let (details, _) = query.begin(Kind::Details);
        assert!(query.finish(details));
        assert!(query.history_loading());
        assert!(!query.foreground_loading());
        query.begin_history(false);
        assert!(reading.cancelled());
        assert!(!query.finish(history));
        assert!(query.blocks_selection());
        query.begin_history(true);
        assert!(
            query.blocks_selection(),
            "do not reopen rows from a pending filter"
        );
    }
    #[test]
    fn replacement_cancels_old_work_and_rejects_late_completion() {
        let mut query = Query::default();
        let (old, cancelled) = query.begin(Kind::History);
        let (new, current) = query.begin(Kind::History);
        assert!(cancelled.cancelled());
        assert!(!current.cancelled());
        assert!(!query.finish(old));
        assert!(query.history_loading());
        assert!(query.finish(new));
        assert!(!query.busy());
        assert!(query.is_current(new));
        assert!(!query.finish(new));
    }
    #[test]
    fn navigation_and_cached_details_have_distinct_loading_lifetimes() {
        let mut query = Query::default();
        let (history, token) = query.begin(Kind::History);
        let (navigation, _) = query.begin(Kind::Navigation);
        assert!(token.cancelled());
        assert!(!query.finish(history));
        assert!(!query.history_loading());
        assert!(!query.busy());
        assert!(query.finish(navigation));
        let (details, token) = query.begin(Kind::Details);
        assert!(!query.is_current(navigation));
        assert!(query.busy());
        assert!(query.finish(details));
        assert!(!query.busy());
        drop(query);
        assert!(token.cancelled());
    }

    extern crate gpui_kit as gpui;
    use super::super::Review;
    use gpui::{AppContext as _, Render as _, component::Root};
    use std::{path::PathBuf, sync::Arc};

    #[gpui::test]
    fn clearing_an_empty_filter_does_not_select_an_unrelated_commit(cx: &mut gpui::TestAppContext) {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(std::env::temp_dir().join(format!(
            "plico-log-selection-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&fixture.0).unwrap();
        std::fs::write(fixture.0.join("review.txt"), "base\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["add", "review.txt"],
            vec![
                "-c",
                "user.name=Audit",
                "-c",
                "user.email=audit@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        ] {
            let result = std::process::Command::new("git")
                .current_dir(&fixture.0)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        cx.update(gpui::component::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(fixture.0.clone(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        let review = review.unwrap();
        review.update(cx, |s, cx| s.refresh(false, cx));
        cx.run_until_parked();
        let previous_files = review.read_with(cx, |s, _| s.files.clone());
        let preview = cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                assert!(s.error.is_none(), "{:?}", s.error);
                assert_eq!(s.log.commits().len(), 1);
                assert_eq!(s.selected, Some(0), "retain existing initial-open behavior");
                s.bottom_preview = true;
                let _ = s.render(w, cx);
                let preview = s.local_preview.as_ref().unwrap().entity_id();
                let message = s.message.clone();
                assert!(!message.is_empty());
                s.refresh(false, cx);
                assert_eq!(
                    s.message, message,
                    "history refresh must retain visible commit details while loading"
                );
                let _ = s.render(w, cx);
                assert_eq!(
                    s.local_preview.as_ref().map(|p| p.entity_id()),
                    Some(preview),
                    "refresh must retain preview through render, not just state updates"
                );
                preview
            })
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                let _ = s.render(w, cx);
                assert_eq!(
                    s.local_preview.as_ref().map(|p| p.entity_id()),
                    Some(preview)
                );
            })
        });
        // New commits move the old row; its content and preview still belong
        // to the original repository/hash, not the former row number.
        let output = std::process::Command::new("git")
            .current_dir(&fixture.0)
            .args([
                "-c",
                "user.name=Audit",
                "-c",
                "user.email=audit@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "new tip",
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        review.update(cx, |s, cx| s.refresh_impl(false, true, None, cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                assert_eq!(s.selected, Some(1));
                assert_eq!(s.log.commits()[s.selected.unwrap()].subject, "base");
                assert!(Arc::ptr_eq(&previous_files, &s.files));
                let _ = s.render(w, cx);
                assert_eq!(
                    s.local_preview.as_ref().map(|p| p.entity_id()),
                    Some(preview)
                );
            })
        });
        let membership = review.read_with(cx, |s, cx| {
            s.project_roots.read(cx).snapshot().unwrap().unwrap()
        });
        review.update(cx, |s, cx| {
            assert_eq!(s.selected, Some(1), "refresh preserves visible selection");
            assert!(
                Arc::ptr_eq(&previous_files, &s.files),
                "unchanged details must not be reloaded after accepting history"
            );
            assert!(!s.log_details_loading());
            s.invalidate_loaded_details(&fixture.0);
            s.refresh_reference_changes(cx);
            assert!(s.log_query.history_loading());
            assert!(!s.log_details_loading());
            assert!(Arc::ptr_eq(&s.files, &previous_files));
            s.select_log_row(0, false, false, false, cx);
            assert_eq!(s.selected, Some(0));
            assert!(
                s.message.is_empty(),
                "never label old details as a new commit"
            );
            assert!(s.log_query.history_loading());
        });
        cx.run_until_parked();
        review.update(cx, |s, cx| {
            assert_eq!(s.selected, Some(0));
            assert!(s.message.contains("new tip"));
            assert!(s.files.is_empty());
            s.select_log_row(1, false, false, false, cx);
        });
        cx.run_until_parked();
        review.update(cx, |s, cx| {
            assert_eq!(s.selected, Some(1));
            assert!(s.message.contains("base"));
            assert!(!s.log_details_loading());
            s.text_filter = Some(plico::git::LogFilter {
                text: "absent-audit-selection".into(),
                ..Default::default()
            });
            s.refresh_log_filter(cx);
            let current = s.project_roots.read(cx).snapshot().unwrap().unwrap();
            assert!(Arc::ptr_eq(&membership, &current));
        });
        cx.run_until_parked();
        review.update(cx, |s, cx| {
            assert!(s.error.is_none(), "{:?}", s.error);
            assert!(s.log.commits().is_empty());
            assert!(s.selected.is_none());
            assert!(s.message.is_empty());
            s.text_filter = None;
            s.refresh_log_filter(cx);
        });
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            assert!(s.error.is_none(), "{:?}", s.error);
            assert_eq!(s.log.commits().len(), 2);
            assert!(
                s.selected.is_none(),
                "clearing filters must preserve empty selection"
            );
            let current = s.project_roots.read(cx).snapshot().unwrap().unwrap();
            assert!(
                Arc::ptr_eq(&membership, &current),
                "filtering must not rediscover project roots"
            );
            assert!(s.message.is_empty());
            assert!(s.files.is_empty());
        });
        let refreshed = review.read_with(cx, |s, _| {
            assert_eq!(
                s.updates.references.as_ref().and_then(|r| r.head.as_ref()),
                s.snapshot.as_ref().and_then(|s| s.head_id.as_ref()),
                "accepted refresh must also advance the refs observation baseline"
            );
            let observation = s.updates.history_observation.as_ref().unwrap();
            assert_eq!(
                observation.references.head,
                s.snapshot.as_ref().unwrap().head_id
            );
            assert_eq!(
                observation.is_shallow(),
                s.snapshot.as_ref().unwrap().shallow
            );
            s.log_query.stamp()
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(6));
        cx.run_until_parked();
        review.read_with(cx, |s, _| {
            assert_eq!(
                s.log_query.stamp(),
                refreshed,
                "the periodic observer must not reload the change already rendered"
            );
        });
    }

    #[gpui::test]
    fn opening_diff_during_refresh_releases_log_loading_state(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            review.unwrap().update(cx, |s, cx| {
                use plico::{
                    diff_target::{Chain, Target},
                    git::{Area, Change},
                };
                s.refresh(false, cx);
                let old = s.log_query.stamp();
                assert!(s.log_query.history_loading());
                let change = Change {
                    area: Area::Untracked,
                    path: "missing.txt".into(),
                    old_path: None,
                    status: "?".into(),
                };
                let target = Target::new(s.repo.clone(), None, change.clone()).unwrap();
                let chain = Chain::new(&target, &[change]).unwrap();
                let tab = cx.new(|_| crate::diff_tab::DiffTab::new(target, chain));
                s.insert_editor_tab(tab.entity_id());
                s.tabs.push(tab);
                s.activate_diff_tab(0, window, cx);
                assert!(
                    !s.log_query.history_loading(),
                    "cancelled Log work must not leave loading stuck"
                );
                assert!(!s.log_query.busy());
                assert!(!s.log_query.finish(old));
                s.refresh(false, cx);
                assert!(s.log_query.history_loading());
                assert!(!s.log_query.finish(old));
                assert!(
                    s.log_query.history_loading(),
                    "a stale result cannot clear the replacement spinner"
                );
            })
        });
    }

    #[gpui::test]
    fn cached_and_empty_selection_complete_without_background_loading(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui::component::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.update(|_, cx| {
            review.unwrap().update(cx, |s, cx| {
                let commit = plico::git::Commit {
                    id: "a".repeat(40),
                    parents: vec![],
                    shallow_boundary: false,
                    committer_timestamp: 0,
                    author: "author".into(),
                    date: String::new(),
                    subject: "cached".into(),
                    refs: vec![],
                };
                let details = Arc::new(plico::git::Details {
                    message: "cached message".into(),
                    author: "author".into(),
                    authored: String::new(),
                    committer: String::new(),
                    committed: String::new(),
                    base: String::new(),
                    files: vec![],
                });
                s.details_cache.insert(&s.repo.path, &commit, details);
                s.log = crate::ui::log_display::Display::fixture_single(&s.repo.path, vec![commit]);
                s.select_commit(0, cx);
                assert!(!s.log_query.busy());
                assert!(s.message.contains("cached message"));
                let cached = s.log_query.stamp();
                s.log_selection = Default::default();
                s.load_log_selection(cx);
                assert!(!s.log_query.busy());
                assert!(!s.log_query.is_current(cached));
                assert!(s.message.is_empty());
            })
        });
    }
}
