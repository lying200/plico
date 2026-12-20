use super::*;
use core::prelude::v1::test;
extern crate gpui_kit as gpui;
use gpui::component::Root;
use std::{fs, time::Duration};
fn settle(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(350));
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
}
#[gpui::test]
fn send_reuse_keep_preview_navigate_and_close(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("plico-usage-view-{}", std::process::id()));
    fs::create_dir_all(root.join("中文 空格")).unwrap();
    fs::write(
        root.join("中文 空格/one.txt"),
        "before\nneedle one\nmiddle\nneedle two\n",
    )
    .unwrap();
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
    for (query, new_tab, expected) in [("one", false, 1), ("two", false, 1), ("needle", true, 2)] {
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        cx.simulate_input(query);
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        panel.update(cx, |s, _| s.new_tab = new_tab);
        if !new_tab {
            settle(cx);
        }
        cx.simulate_keystrokes("ctrl-enter");
        settle(cx);
        settle(cx);
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            let f = &review.read(cx).find_window;
            assert!(f.visible && f.focus.as_ref().unwrap().is_focused(w));
            assert_eq!(f.tabs.len(), expected);
            assert_eq!(f.current().memory.query, query);
            assert!(review.read(cx).file_tabs.is_empty());
        });
    }
    cx.simulate_keystrokes("down");
    settle(cx);
    review.read_with(cx, |s, _| {
        assert!(s.find_window.current().selected == Row::Hit(1))
    });
    cx.simulate_keystrokes("enter");
    settle(cx);
    review.read_with(cx, |s, _| {
        assert_eq!(s.file_tabs.len(), 1);
        assert_eq!(s.search_memory.as_ref().unwrap().position.line, 3);
    });
    cx.simulate_input("draft ");
    cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            s.toggle_find_window(w, cx);
            s.toggle_find_window(w, cx);
        })
    });
    settle(cx);
    cx.simulate_keystrokes("up enter");
    settle(cx);
    review.read_with(cx, |s, cx| {
        assert!(s.file_tabs[0].read(cx).dirty(cx));
        assert_eq!(s.search_memory.as_ref().unwrap().position.line, 1);
    });
    cx.update(|w, cx| review.update(cx, |s, cx| s.find_window.activate(w, cx)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-f4");
    settle(cx);
    review.read_with(cx, |s, _| {
        assert_eq!(s.find_window.tabs.len(), 1);
        assert_eq!(s.find_window.current().memory.query, "two");
        assert_eq!(s.file_tabs.len(), 1);
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    review.read_with(cx, |s, _| {
        assert!(!s.find_window.visible && s.find_window.available())
    });
    cx.update(|w, cx| review.update(cx, |s, cx| s.toggle_find_window(w, cx)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-f4");
    settle(cx);
    review.read_with(cx, |s, _| {
        assert!(!s.find_window.available() && !s.find_window.visible)
    });
    fs::remove_dir_all(root).unwrap();
}
