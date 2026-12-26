extern crate gpui_kit as gpui;
use super::*;
use core::prelude::v1::test;
use gpui::component::Root;
use std::{cell::RefCell, rc::Rc};

#[gpui::test]
fn cut_marks_then_pastes_to_the_selected_folder_and_ignores_replaced_clipboard(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui::component::init);
    let messages = Rc::new(RefCell::new(Vec::new()));
    let sent = messages.clone();
    let mut tree = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let view = cx.new(|cx| ProjectView::new(PathBuf::from("/test-project"), cx));
        view.update(cx, |s, cx| {
            s.task = Task::ready(());
            s.loading = None;
            s.directories.insert(
                PathBuf::new(),
                vec![
                    Entry {
                        path: "dest".into(),
                        kind: Kind::Directory,
                    },
                    Entry {
                        path: "source.txt".into(),
                        kind: Kind::File,
                    },
                ],
            );
            s.rebuild();
            s.select(2);
            s.focus.focus(w, cx);
        });
        cx.subscribe(&view, move |_, _, e: &Request, _| {
            sent.borrow_mut().push(e.clone())
        })
        .detach();
        tree = Some(view.clone());
        Root::new(view, w, cx)
    });
    let tree = tree.unwrap();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.simulate_keystrokes("ctrl-x");
    cx.run_until_parked();
    assert!(messages.borrow().is_empty());
    tree.read_with(cx, |s, _| assert!(s.is_cut(&s.rows[2].0)));
    cx.simulate_keystrokes("up ctrl-v");
    cx.run_until_parked();
    assert_eq!(messages.borrow().len(), 1);
    {
        let events = messages.borrow();
        assert_eq!(events[0].action, FileAction::Move);
        assert_eq!(events[0].source.path, Path::new("source.txt"));
        assert_eq!(events[0].directory, Path::new("dest"));
    }
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("other".into())));
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    assert_eq!(messages.borrow().len(), 1);
    tree.read_with(cx, |s, _| assert!(s.clipboard.is_none()));
    cx.simulate_keystrokes("end ctrl-c up ctrl-v");
    cx.run_until_parked();
    assert_eq!(messages.borrow()[1].action, FileAction::Copy);
    cx.simulate_keystrokes("alt-insert");
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(messages.borrow()[2].action, FileAction::NewFile);
}
