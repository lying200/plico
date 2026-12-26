use super::*;
use core::prelude::v1::test;
use gpui::{KeyContext, TestAppContext};
use std::collections::HashSet;

#[gpui::test]
fn catalog_is_stable_and_context_sensitive(cx: &mut TestAppContext) {
    cx.update(gpui::component::init);
    cx.update(init);
    cx.update(|cx| {
        let count = cx.key_bindings().borrow().bindings().len();
        init(cx);
        assert_eq!(count, cx.key_bindings().borrow().bindings().len());
        let c = &cx.global::<Active>().catalog;
        // A new typed action in a Plico namespace must be visible in Settings.
        for &name in cx.all_action_names() {
            if !matches!(
                name.split("::").next().unwrap_or_default(),
                "review"
                    | "version_compare"
                    | "commit_editor"
                    | "file_history_view"
                    | "local_review"
                    | "path_chooser"
                    | "paths_filter_menu"
                    | "project_browser"
                    | "push_review"
                    | "stash_review"
                    | "branch_compare_files"
                    | "push_update"
                    | "user_filter_menu"
            ) {
                continue;
            }
            if !plico::project_files::operations::RECYCLE_SUPPORTED
                && name == "project_browser::DeleteProjectItems"
            {
                continue;
            }
            assert!(
                c.entries.iter().any(|e| e.action.name() == name),
                "missing {name}"
            );
        }
        let mut ids = HashSet::new();
        for entry in &c.entries {
            assert!(ids.insert(&entry.id), "duplicate {}", entry.id);
        }
        assert!(
            c.entries
                .iter()
                .any(|e| e.scope == "Input" && e.name.0 == "Backspace")
        );
        let i = c
            .entries
            .iter()
            .position(|e| e.scope == "History" && e.defaults.iter().any(|k| k == "f2"))
            .unwrap();
        let changes = Overrides::new();
        assert!(c.conflicts(i, "f2", &changes, cx).is_empty());
        assert!(
            c.conflicts(i, "ctrl-o", &changes, cx)
                .iter()
                .any(|(j, _)| c.entries[*j].scope == "Review")
        );
        let local_diff = c
            .entries
            .iter()
            .position(|e| e.scope == "LocalChanges" && e.name.0 == "Show Diff")
            .unwrap();
        assert!(c.conflicts(local_diff, "ctrl-d", &changes, cx).is_empty());
        assert!(c.entries[local_diff].blocks_text_input("shift-x"));
        assert!(!c.entries[i].blocks_text_input("x"));
        assert!(collides("ctrl-k", "ctrl-k ctrl-d", cx));
        assert!(!collides("ctrl-k ctrl-c", "ctrl-k ctrl-d", cx));
    });
}

#[gpui::test]
fn applied_map_replaces_old_shortcuts_without_losing_component_keys(cx: &mut TestAppContext) {
    cx.update(gpui::component::init);
    cx.update(init);
    cx.update(|cx| {
        let catalog = cx.global::<Active>().catalog.clone();
        let mut changes = Overrides::new();
        for entry in &catalog.entries {
            if entry
                .action
                .as_any()
                .is::<crate::ui_actions::OpenSettings>()
            {
                entry.set(vec!["ctrl-alt-shift-f9".into()], &mut changes);
            } else if entry.allows_gesture()
                || entry.scope == "LocalChanges" && entry.name.0 == "Show Diff"
            {
                entry.set(Vec::new(), &mut changes);
            } else if entry.scope == "Input" && entry.name.0 == "Undo" {
                entry.set(vec!["ctrl-k ctrl-z".into()], &mut changes);
            }
        }
        let folder = std::env::temp_dir().join(format!("plico-keymap-{}", std::process::id()));
        let path = folder.join("keymap.json");
        storage::write(&path, &changes).unwrap();
        let restored = storage::read(&path, &catalog).unwrap();
        assert_eq!(changes, restored);
        let bindings = catalog.bindings(&restored, cx).unwrap();
        publish(
            Active {
                catalog: catalog.clone(),
                changes: restored,
                warning: None,
            },
            bindings,
            cx,
        );
        init(cx);
        assert!(!double_shift_enabled(cx));
        assert_eq!(
            shortcut("Review", &crate::ui_actions::OpenSettings, cx),
            "Ctrl+Alt+Shift+F9"
        );
        let matches = |key: &str, scopes: &[&str]| {
            let input = key
                .split(' ')
                .map(|s| Keystroke::parse(s).unwrap())
                .collect::<Vec<_>>();
            let stack = scopes
                .iter()
                .map(|s| KeyContext::parse(s).unwrap())
                .collect::<Vec<_>>();
            cx.key_bindings()
                .borrow()
                .bindings_for_input(&input, &stack)
                .0
        };
        assert!(matches("ctrl-alt-s", &["Review"]).is_empty());
        assert_eq!(matches("ctrl-alt-shift-f9", &["Review"]).len(), 1);
        assert!(matches("ctrl-d", &["Review", "LocalChanges"]).is_empty());
        assert!(!matches("ctrl-d", &["Review", "Files"]).is_empty());
        assert!(matches("ctrl-z", &["Review", "Input"]).is_empty());
        assert!(!matches("ctrl-k ctrl-z", &["Review", "Input"]).is_empty());
        assert!(!matches("ctrl-c", &["Review", "Input"]).is_empty());
        assert_eq!(matches("f2", &["Review", "BranchPopup"]).len(), 1);
        assert_eq!(matches("f2", &["Review", "History"]).len(), 1);
        storage::write(&path, &Overrides::new()).unwrap();
        assert!(storage::read(&path, &catalog).unwrap().is_empty());
        std::fs::write(&path, b"{bad json").unwrap();
        assert!(storage::read(&path, &catalog).is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(folder).unwrap();
    });
}

#[gpui::test]
fn apply_and_reset_reach_open_and_future_project_windows(cx: &mut TestAppContext) {
    use crate::ui_actions::OpenSettings;
    use gpui::{AnyWindowHandle, Context, Entity, FocusHandle, Window, div, prelude::*};
    struct Project {
        focus: FocusHandle,
        invocations: usize,
    }
    impl Render for Project {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus)
                .key_context("Review")
                .on_action(cx.listener(|s, _: &OpenSettings, _, _| s.invocations += 1))
        }
    }
    fn project(cx: &mut TestAppContext) -> (Entity<Project>, AnyWindowHandle) {
        let (project, view) = cx.add_window_view(|w, cx| {
            init(cx);
            let focus = cx.focus_handle();
            focus.focus(w, cx);
            Project {
                focus,
                invocations: 0,
            }
        });
        let window = view.update(|w, cx| {
            w.draw(cx).clear(cx);
            w.window_handle()
        });
        (project, window)
    }

    cx.update(gpui::component::init);
    let a = project(cx);
    let b = project(cx);
    let mut changes = Overrides::new();
    changes.insert(
        "Review/review::OpenSettings".into(),
        vec!["ctrl-alt-shift-f9".into()],
    );
    cx.update(|cx| {
        let denied =
            |_: &Overrides| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(apply_with(changes.clone(), denied, cx).is_err());
        assert_eq!(shortcut("Review", &OpenSettings, cx), "Ctrl+Alt+S");
        apply_with(changes, |_| Ok(()), cx).unwrap();
    });
    let c = project(cx);
    for (view, window) in [&a, &b, &c] {
        cx.simulate_keystrokes(*window, "ctrl-alt-s");
        assert_eq!(view.read_with(cx, |s, _| s.invocations), 0);
        cx.simulate_keystrokes(*window, "ctrl-alt-shift-f9");
        assert_eq!(view.read_with(cx, |s, _| s.invocations), 1);
    }
    cx.update(|cx| apply_with(Overrides::new(), |_| Ok(()), cx).unwrap());
    for (view, window) in [&a, &b, &c] {
        cx.simulate_keystrokes(*window, "ctrl-alt-shift-f9");
        assert_eq!(view.read_with(cx, |s, _| s.invocations), 1);
        cx.simulate_keystrokes(*window, "ctrl-alt-s");
        assert_eq!(view.read_with(cx, |s, _| s.invocations), 2);
    }
}

#[test]
fn special_keys_and_malformed_input() {
    assert_eq!(display("ctrl-alt-shift-f9"), "Ctrl+Alt+Shift+F9");
    assert_eq!(display("alt-shift--"), "Alt+Shift+-");
    assert_eq!(display("ctrl-k ctrl-d"), "Ctrl+K, Ctrl+D");
    for key in [
        "",
        "ctrl",
        "shift",
        "ctrl-alt",
        "ctrl-unknown",
        "a b c",
        "a  b",
        "ctrl-",
    ] {
        assert!(!valid_shortcut(key), "{key}");
    }
}
