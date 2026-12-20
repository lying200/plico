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

#[gpui::test]
fn rerun_keeps_tab_scope_and_recent_masks_when_project_selection_changes(
    cx: &mut gpui::TestAppContext,
) {
    let root = std::env::temp_dir().join(format!("plico-tab-scope-{}", std::process::id()));
    for name in ["甲 文件", "乙"] {
        fs::create_dir_all(root.join(name)).unwrap();
        fs::write(root.join(name).join("x.txt"), "needle").unwrap();
    }
    let mut scopes = Scopes {
        items: vec![
            NamedScope {
                name: "A".into(),
                pattern: "file:甲 文件//*".into(),
            },
            NamedScope {
                name: "B".into(),
                pattern: "file:乙//*".into(),
            },
        ],
        text: Some("A".into()),
        files: None,
    };
    scopes.save(&root).unwrap();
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
    for (name, mask) in [("A", "*.txt"), ("B", "!*.md")] {
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        cx.simulate_input("needle");
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.update(|w, cx| {
            panel.update(cx, |s, cx| {
                s.new_tab = true;
                s.filters.mask = true;
                s.mask.update(cx, |field, cx| field.set_value(mask, w, cx));
                s.choose(RangeMode::Named, Some(name.into()), w, cx);
            })
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-enter");
        settle(cx);
    }
    fs::write(root.join("甲 文件/new.txt"), "needle").unwrap();
    cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            let f = &mut s.find_window;
            assert_eq!(f.tabs.len(), 2);
            assert_eq!(f.tabs[0].hits.len(), 1);
            assert_eq!(f.tabs[1].hits.len(), 1);
            f.selected = 0;
            s.rerun_find(w, cx);
            s.find_window.selected = 1;
        })
    });
    settle(cx);
    review.read_with(cx, |s, _| {
        let f = &s.find_window;
        assert_eq!(f.selected, 1);
        assert_eq!(f.tabs[0].hits.len(), 2);
        assert!(f.tabs[0].hits.iter().all(|h| h.path.starts_with("甲 文件")));
        assert!(f.tabs[1].hits[0].path.starts_with("乙"));
    });
    scopes.text = Some("B".into());
    scopes.items.remove(0);
    scopes.save(&root).unwrap();
    cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            s.find_window.selected = 0;
            s.edit_find(w, cx);
        })
    });
    settle(cx);
    review.read_with(cx, |s, cx| {
        let panel = s.search_panel.as_ref().unwrap().upgrade().unwrap();
        let p = panel.read(cx);
        assert!(p.mode == RangeMode::Named && p.scopes.selected(false).is_none());
        assert_eq!(p.results.hits.len(), 3);
        assert_eq!(p.masks[0], "!*.md");
        assert_eq!(p.mask.read(cx).value(), "*.txt");
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.update(|w, cx| review.update(cx, |s, cx| s.activate_find_row(Row::Hit(0), true, w, cx)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-f");
    settle(cx);
    review.read_with(cx, |s, cx| {
        let panel = s.search_panel.as_ref().unwrap().upgrade().unwrap();
        assert_eq!(panel.read(cx).results.hits.len(), 3);
        assert_eq!(panel.read(cx).masks[0], "!*.md");
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(Scopes::load(&root).unwrap(), scopes);
    cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            s.rerun_find(w, cx);
            let token = s
                .find_window
                .current()
                .refresh
                .as_ref()
                .unwrap()
                .token
                .clone();
            s.close_find_tab(0, w, cx);
            assert!(token.cancelled());
        })
    });
    settle(cx);
    review.read_with(cx, |s, _| assert_eq!(s.find_window.current().scope, "B"));
    fs::remove_dir_all(root).unwrap();
}
