use super::*;
use core::prelude::v1::test;
extern crate gpui_kit as gpui;
use gpui::component::Root;

#[gpui::test]
fn conflict_confirmation_and_reset_change_only_the_selected_keys(cx: &mut gpui::TestAppContext) {
    cx.update(gpui::component::init);
    cx.update(crate::ui::init);
    let mut panel = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let view = cx.new(|cx| Panel::new(w, cx));
        view.read(cx).focus.clone().focus(w, cx);
        panel = Some(view.clone());
        Root::new(view, w, cx)
    });
    let panel = panel.unwrap();
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.simulate_keystrokes("down right down menu");
    cx.run_until_parked();
    cx.update(|_, cx| assert!(panel.read(cx).edit_menu_open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let (settings, open) = cx.update(|w, cx| {
        panel.update(cx, |p, cx| {
            assert!(!p.edit_menu_open);
            assert!(matches!(p.selection, Some(Row::Action(_))));
            let settings = p
                .catalog
                .entries
                .iter()
                .position(|e| e.id == "Review/review::OpenSettings")
                .unwrap();
            let open = p
                .catalog
                .entries
                .iter()
                .position(|e| e.id == "Review/review::Open")
                .unwrap();
            p.edit(settings, Edit::Record(None), w, cx);
            (settings, open)
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-o enter");
    cx.run_until_parked();
    cx.update(|w, cx| {
        assert!(!panel.read(cx).modified(cx));
        let recorder = panel.read(cx).recorder.as_ref().unwrap().upgrade().unwrap();
        recorder.update(cx, |s, cx| s.finish(true, w, cx));
        panel.update(cx, |p, cx| {
            assert_eq!(
                p.catalog.entries[settings].keys(&p.changes),
                ["ctrl-alt-s", "ctrl-o"]
            );
            assert!(p.catalog.entries[open].keys(&p.changes).is_empty());
            p.edit(settings, Edit::Remove(1), w, cx);
            assert_eq!(p.catalog.entries[settings].keys(&p.changes), ["ctrl-alt-s"]);
            assert_eq!(p.changes.len(), 1);
            p.edit(open, Edit::Reset, w, cx);
            assert!(!p.modified(cx));
            p.edit(settings, Edit::Clear, w, cx);
            assert!(p.modified(cx));
            p.restore_defaults(cx);
            assert!(!p.modified(cx));
        });
    });
}

#[gpui::test]
fn recording_and_search_never_run_the_underlying_action(cx: &mut gpui::TestAppContext) {
    cx.update(gpui::component::init);
    cx.update(crate::ui::init);
    let mut view = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let review = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
        view = Some(review.clone());
        Root::new(review, w, cx)
    });
    let review = view.unwrap();
    let (panel, index) = cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            s.open_settings(w, cx);
            s.select_settings_page(Page::Keymap, w, cx);
            let panel = s.settings_draft.as_ref().unwrap().keymap.clone().unwrap();
            let index = panel
                .read(cx)
                .catalog
                .entries
                .iter()
                .position(|e| e.id == "Review/review::OpenSettings")
                .unwrap();
            (panel, index)
        })
    });
    cx.run_until_parked();
    cx.update(|w, cx| {
        w.draw(cx).clear(cx);
        panel.update(cx, |s, cx| s.edit(index, Edit::Record(Some(0)), w, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-o escape");
    cx.run_until_parked();
    cx.update(|w, cx| {
        assert!(review.read(cx).settings_open);
        assert!(w.has_active_dialog(cx));
        assert!(!panel.read(cx).modified(cx));
        panel.update(cx, |s, cx| s.edit(index, Edit::Record(Some(0)), w, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-alt-shift-f9 enter");
    cx.run_until_parked();
    cx.update(|w, cx| {
        assert!(review.read(cx).settings_modified(cx));
        assert_eq!(keymap::shortcut("Review", &OpenSettings, cx), "Ctrl+Alt+S");
        let p = panel.read(cx);
        assert_eq!(
            p.catalog.entries[index].keys(&p.changes),
            ["ctrl-alt-shift-f9"]
        );
        panel.update(cx, |s, cx| recorder::open(s, None, w, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-alt-shift-f9 enter");
    cx.run_until_parked();
    cx.update(|w, cx| {
        let p = panel.read(cx);
        assert_eq!(p.by_key.as_deref(), Some("ctrl-alt-shift-f9"));
        assert!(p.rows(cx).contains(&Row::Action(index)));
        review.update(cx, |s, cx| s.close_settings(cx));
        w.close_dialog(cx);
        assert_eq!(keymap::shortcut("Review", &OpenSettings, cx), "Ctrl+Alt+S");
    });
}
