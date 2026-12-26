extern crate gpui_kit as gpui;
use super::*;
use core::prelude::v1::test;
use gpui::component::Root;
use plico::project_files::Entry;
use std::{fs, time::Duration};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn settle(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.run_until_parked();
}
fn request(
    view: &Entity<ProjectView>,
    action: FileAction,
    item: &str,
    kind: ItemKind,
    cx: &mut gpui::VisualTestContext,
) {
    cx.update(|_, cx| {
        view.update(cx, |_, cx| {
            cx.emit(FileRequest {
                action,
                source: Entry {
                    path: item.into(),
                    kind,
                },
                directory: PathBuf::new(),
                marker: None,
            })
        })
    });
    settle(cx);
    cx.update(|w, cx| assert!(w.has_active_dialog(cx)));
}

#[gpui::test]
fn new_and_rename_follow_the_saved_source_and_preserve_the_extension(
    cx: &mut gpui::TestAppContext,
) {
    let root = Fixture(std::env::temp_dir().join(format!("plico-new-ui-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    cx.update(gpui::component::init);
    cx.update(crate::ui::init);
    let mut owner = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let review = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
        owner = Some(review.clone());
        Root::new(review, w, cx)
    });
    let owner = owner.unwrap();
    let tree = cx.update(|w, cx| {
        owner.update(cx, |s, cx| {
            s.welcome = false;
            s.repo = Repository::new(&root.0);
            s.toggle_project(w, cx);
            s.project_view.clone().unwrap()
        })
    });
    settle(cx);
    request(&tree, FileAction::NewFile, "", ItemKind::Directory, cx);
    cx.simulate_input("old.txt");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(root.0.join("old.txt").is_file());
    cx.update(|w, cx| {
        owner.update(cx, |s, cx| {
            let file = s.file_tabs[s.active_file_index().unwrap()].clone();
            file.update(cx, |tab, cx| tab.focus_viewer(w, cx));
        })
    });
    settle(cx);
    cx.simulate_input("draft");
    request(&tree, FileAction::Rename, "old.txt", ItemKind::File, cx);
    assert_eq!(fs::read(root.0.join("old.txt")).unwrap(), b"draft");
    cx.simulate_input("new");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fs::read(root.0.join("new.txt")).unwrap(), b"draft");
    assert!(!root.0.join("old.txt").exists());
    owner.read_with(cx, |s, cx| {
        let tab = s.file_tabs[s.active_file_index().unwrap()].read(cx);
        assert_eq!(tab.path, Path::new("new.txt"));
        assert!(s.documents.get(&root.0, Path::new("old.txt")).is_none());
        assert!(s.documents.get(&root.0, Path::new("new.txt")).is_some());
        assert!(!s.documents.locked());
    });
    request(&tree, FileAction::Copy, "new.txt", ItemKind::File, cx);
    cx.simulate_input("copy");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fs::read(root.0.join("copy.txt")).unwrap(), b"draft");
    request(&tree, FileAction::Delete, "copy.txt", ItemKind::File, cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(fs::read(root.0.join("copy.txt")).unwrap(), b"draft");

    request(&tree, FileAction::NewDirectory, "", ItemKind::Directory, cx);
    cx.simulate_input("inside");
    cx.simulate_keystrokes("enter");
    settle(cx);
    request(&tree, FileAction::Move, "new.txt", ItemKind::File, cx);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("inside");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fs::read(root.0.join("inside/new.txt")).unwrap(), b"draft");
    request(&tree, FileAction::Rename, "inside", ItemKind::Directory, cx);
    cx.simulate_input("after");
    cx.simulate_keystrokes("enter");
    settle(cx);
    owner.read_with(cx, |s, cx| {
        assert_eq!(s.file_tabs.len(), 2);
        assert_eq!(
            s.file_tabs[s.active_file_index().unwrap()].read(cx).path,
            Path::new("copy.txt")
        );
        assert!(
            s.file_tabs
                .iter()
                .any(|t| t.read(cx).path == Path::new("after/new.txt"))
        );
        assert!(s.documents.get(&root.0, Path::new("new.txt")).is_none());
        assert!(
            s.documents
                .get(&root.0, Path::new("inside/new.txt"))
                .is_none()
        );
        assert!(
            s.documents
                .get(&root.0, Path::new("after/new.txt"))
                .is_some()
        );
    });
    assert_eq!(fs::read(root.0.join("after/new.txt")).unwrap(), b"draft");
}
