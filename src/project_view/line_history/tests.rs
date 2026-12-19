extern crate gpui_kit as gpui;
use super::{Duration, EditorState, FileTab, PathBuf, Position, t};
use gpui::{AppContext as _, EntityInputHandler as _};

#[gpui::test]
fn line_history_cancels_on_move_preedit_and_deactivation(cx: &mut gpui::TestAppContext) {
    cx.update(gpui::component::init);
    let mut handles = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let root = std::env::temp_dir().join("plico-line-inactive");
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
    assert!(first.cancelled());
    let second = tab.read_with(cx, |tab, _| {
        let state = tab.line_history.as_ref().unwrap();
        assert_eq!(state.row, 1);
        state.token.clone()
    });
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
            assert!(state.id.is_none());
            assert_eq!(state.label, t("Unsaved changes"));
            let last = state.token.clone();
            tab.deactivate(cx);
            assert!(last.cancelled() && tab.line_history.is_none());
        })
    });
}
