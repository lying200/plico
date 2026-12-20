extern crate gpui_kit as gpui;
use super::{Duration, EditorState, FileTab, PathBuf, Position};
use gpui::{AppContext as _, EntityInputHandler as _};

#[gpui::test]
fn line_history_survives_caret_motion_and_remaps_preedit_before_deactivation(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui::component::init);
    let mut handles = None;
    let dir = std::env::temp_dir().join(format!("plico-blame-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("示例 file.rs"), "one\ntwo\nthree").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Three rows",
        ],
    ] {
        let mut git = std::process::Command::new("git");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut git, 0x08000000);
        assert!(
            git.args(args)
                .current_dir(&dir)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let (_, cx) = cx.add_window_view(|w, cx| {
        let root = dir.clone();
        let path = PathBuf::from("示例 file.rs");
        let documents = crate::editing::Documents::default();
        let editing = documents.get_or_create(
            root.clone(),
            path.clone(),
            plico::file_document::Document::new(b"one\ntwo\nthree".to_vec()).unwrap(),
            |text, cx| cx.new(|cx| EditorState::new(w, cx).default_value(text.to_owned())),
            cx,
        );
        let editor = editing.read(cx).editor.clone();
        let tab = cx.new(|cx| {
            let mut tab = FileTab::new(root, path);
            tab.documents = documents;
            tab.attach_document(editing, cx);
            tab
        });
        handles = Some((tab.clone(), editor));
        gpui::component::Root::new(tab, w, cx)
    });
    let (tab, editor) = handles.unwrap();
    let first = cx.update(|w, cx| {
        tab.update(cx, |tab, cx| {
            assert!(tab.line_history.is_none());
            tab.toggle_line_history(w, cx);
            tab.line_history.as_ref().unwrap().token.clone()
        })
    });
    cx.update(|w, cx| {
        editor.update(cx, |e, cx| {
            e.set_cursor_position(Position::new(1, 0), w, cx)
        })
    });
    cx.run_until_parked();
    assert!(!first.cancelled());
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    let (second, original) = tab.read_with(cx, |tab, _| {
        let state = tab.line_history.as_ref().unwrap();
        assert_eq!(state.rows.len(), 3);
        (state.mapping.clone(), state.rows[0].clone().unwrap())
    });
    cx.update(|_, cx| tab.update(cx, |tab, cx| tab.refresh_line_history(true, cx)));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    assert!(first.cancelled());
    assert!(!second.cancelled());
    assert!(tab.read_with(cx, |tab, _| tab.matches_annotation(0, &original)));
    cx.update(|w, cx| {
        editor.update(cx, |e, cx| {
            e.replace_and_mark_text_in_range(Some(4..7), "中", Some(1..1), w, cx);
        })
    });
    cx.run_until_parked();
    assert!(second.cancelled());
    cx.executor().advance_clock(Duration::from_millis(260));
    cx.run_until_parked();
    cx.update(|_, cx| {
        tab.update(cx, |tab, cx| {
            let state = tab.line_history.as_ref().unwrap();
            assert!(state.rows[0].is_some() && state.rows[1].is_none() && state.rows[2].is_some());
            assert!(!tab.matches_annotation(0, &original));
            let last = state.token.clone();
            tab.deactivate(cx);
            assert!(last.cancelled() && tab.line_history.is_none());
            assert!(tab.annotations_enabled);
            assert!(!tab.matches_annotation(0, &original));
        })
    });
    std::fs::remove_dir_all(dir).unwrap();
}
