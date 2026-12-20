extern crate gpui_kit as gpui;
use super::*;
use core::prelude::v1::test;
use gpui::component::Root;
use std::{fs, time::Duration};

fn settle(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(350));
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
}

#[gpui::test]
fn apply_cancel_and_ok_have_distinct_scope_selection_semantics(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("plico-范围-{}", std::process::id()));
    fs::create_dir_all(root.join("子 目录")).unwrap();
    fs::write(root.join("子 目录/Demo.txt"), "needle").unwrap();
    fs::write(root.join("keep.txt"), "needle").unwrap();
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
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-f");
    settle(cx);
    let panel = review.read_with(cx, |s, _| {
        s.search_panel.as_ref().unwrap().upgrade().unwrap()
    });
    let edit = |cx: &mut gpui::VisualTestContext| {
        cx.update(|w, cx| panel.update(cx, |s, cx| s.edit_scope(w, cx)));
        settle(cx);
        panel.read_with(cx, |s, _| s.scope_editor.clone().unwrap())
    };
    let editor = edit(cx);
    cx.update(|w, cx| editor.update(cx, |s, cx| s.new_scope(w, cx)));
    settle(cx);
    cx.simulate_input("Local files");
    cx.simulate_keystrokes("enter");
    settle(cx);
    cx.update(|w, cx| {
        editor.update(cx, |s, cx| {
            assert_eq!(s.draft.items[0].name, "Local files");
            assert_eq!(s.tree.count, Some(Ok((0, 2, false))));
            s.toggle_dir("子 目录".into(), cx);
            s.list_focus.focus(w, cx);
        })
    });
    settle(cx);
    cx.update(|w, cx| {
        editor.update(cx, |s, cx| {
            assert_eq!(s.tree.count, Some(Ok((0, 2, false))));
            let previous = s.tree.count_token.clone();
            s.tree.choose("子 目录", false, false);
            assert!(s.tree.enabled(true));
            s.edit_pattern(false, true, w, cx);
            assert!(previous.cancelled());
            assert!(s.tree.count.is_none());
        })
    });
    settle(cx);
    editor.update(cx, |s, cx| {
        assert_eq!(s.tree.count, Some(Ok((1, 2, false))));
        assert!(s.save(false, cx));
        assert_eq!(s.saved, s.draft);
        s.tree.choose("子 目录/Demo.txt", false, false);
        assert!(!s.tree.enabled(true));
        assert!(s.tree.enabled(false));
    });
    let applied = Scopes::load(&root).unwrap();
    assert!(applied.text.is_none() && applied.files.is_none());
    cx.update(|w, cx| {
        editor.update(cx, |s, cx| {
            s.edit_pattern(false, false, w, cx);
            assert_ne!(s.draft, s.saved);
            s.finish(false, w, cx);
            assert!(s.tree.count_token.cancelled());
        })
    });
    settle(cx);
    assert_eq!(Scopes::load(&root).unwrap(), applied);
    let editor = edit(cx);
    cx.update(|w, cx| {
        editor.update(cx, |s, cx| {
            s.duplicate(w, cx);
            s.step(true, true, w, cx);
            s.remove(w, cx);
            assert_eq!(s.draft, applied);
            s.finish(true, w, cx);
        })
    });
    settle(cx);
    let saved = Scopes::load(&root).unwrap();
    assert_eq!(saved.text.as_deref(), Some("Local files"));
    assert!(saved.files.is_none());
    cx.simulate_input("needle");
    settle(cx);
    panel.read_with(cx, |p, _| assert_eq!(p.results.hits.len(), 1));
    cx.simulate_keystrokes("escape");
    fs::remove_dir_all(root).unwrap();
}
