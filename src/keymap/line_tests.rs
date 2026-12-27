//! Exercise actual focus-based dispatch, including the outer Ctrl+D binding.
use super::{Active, Overrides, apply_with, init};
use crate::{editing::Documents, unified_editing::UnifiedEditing};
use gpui::component::{
    Root,
    diff::{DiffFile, DiffSide},
    input::{Editor, EditorState},
};
use gpui::{Entity, TestAppContext, VisualTestContext, Window, div, prelude::*};
use gpui_kit as gpui;

struct View(Entity<EditorState>, bool);

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .key_context("Review")
            .on_action(cx.listener(|_, _: &crate::ui_actions::Expand, _, _| {
                panic!("editor key leaked to Show Diff")
            }))
            .child(Editor::new(&self.0).readonly(self.1).h_full())
    }
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    text: &'static str,
    language: &'static str,
    readonly: bool,
) -> (Entity<EditorState>, &'a mut VisualTestContext) {
    cx.update(gpui::component::init);
    cx.update(init);
    let mut editor = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .default_value(text)
                .language(language)
        });
        editor = Some(state.clone());
        let view = cx.new(|_| View(state, readonly));
        Root::new(view, window, cx)
    });
    let editor = editor.unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.focus(window, cx));
    });
    (editor, cx)
}

#[gpui::test]
fn smart_home_toggles_indent_and_column_zero_and_keeps_shift_anchor(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "  foo();\n  bar();", "typescript", false);
    e.update(cx, |e, cx| e.set_selected_range(8..8, cx));
    for (keys, expected) in [
        ("shift-home", 2..8),
        ("shift-home", 0..8),
        ("home", 2..2),
        ("home", 0..0),
    ] {
        cx.simulate_keystrokes(keys);
        assert_eq!(e.read_with(cx, |e, _| e.selected_range()), expected);
    }
}

#[gpui::test]
fn comment_respects_exclusive_end_and_unicode_and_undo(cx: &mut TestAppContext) {
    let original = "  foo();\n  变量();\n  next();\n";
    let end = original.find("  next").unwrap();
    let (e, cx) = open(cx, original, "typescript", false);
    e.update(cx, |e, cx| {
        e.set_selected_range_with_direction(0..end, true, cx)
    });
    cx.simulate_keystrokes("ctrl-/");
    e.read_with(cx, |e, _| {
        assert_eq!(
            e.text().to_string(),
            "//   foo();\n//   变量();\n  next();\n"
        );
        assert_eq!(e.selected_range(), 0..end + 6);
        assert_eq!(e.cursor_position().line, 0);
    });
    for keys in ["ctrl-z", "ctrl-y ctrl-/"] {
        cx.simulate_keystrokes(keys);
        e.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), original);
            assert_eq!(e.selected_range(), 0..end);
        });
    }
    e.update(cx, |e, cx| e.set_selected_range(8..8, cx));
    cx.simulate_keystrokes("ctrl-/");
    assert_eq!(e.read_with(cx, |e, _| e.cursor_position().line), 1);
}

#[gpui::test]
fn duplicate_line_or_selection_and_move_block_at_eof(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "top\nabc\nend", "rust", false);
    e.update(cx, |e, cx| e.set_selected_range(4..7, cx));
    cx.simulate_keystrokes("ctrl-d");
    e.read_with(cx, |e, _| {
        assert_eq!(e.text().to_string(), "top\nabcabc\nend");
        assert_eq!(e.selected_range(), 7..10);
    });
    cx.simulate_keystrokes("ctrl-z");
    e.update(cx, |e, cx| e.set_selected_range(9..9, cx));
    cx.simulate_keystrokes("ctrl-d");
    e.read_with(cx, |e, _| {
        assert_eq!(e.text().to_string(), "top\nabc\nend\nend");
        assert_eq!(e.selected_range(), 13..13);
    });
    cx.simulate_keystrokes("ctrl-z");
    e.update(cx, |e, cx| e.set_selected_range(0..8, cx));
    cx.simulate_keystrokes("alt-shift-up alt-shift-down");
    e.read_with(cx, |e, _| {
        assert_eq!(e.text().to_string(), "end\ntop\nabc");
        assert_eq!(e.selected_range(), 4..11);
    });
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        e.read_with(cx, |e, _| e.text().to_string()),
        "top\nabc\nend"
    );
}

#[gpui::test]
fn adjacent_cursors_move_once_and_comment_as_one_undo(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "x\ny\nz\n", "python", false);
    e.update(cx, |e, cx| {
        e.set_selected_range(0..0, cx);
        e.add_selection(2..2, cx);
    });
    for (keys, text) in [
        ("alt-shift-down", "z\nx\ny\n"),
        ("ctrl-/", "z\n# x\n# y\n"),
        ("ctrl-z", "z\nx\ny\n"),
        ("ctrl-d", "z\nx\nx\ny\ny\n"),
        ("ctrl-z ctrl-z", "x\ny\nz\n"),
    ] {
        cx.simulate_keystrokes(keys);
        assert_eq!(e.read_with(cx, |e, _| e.text().to_string()), text);
    }
}

#[gpui::test]
fn duplicate_does_not_insert_a_line_inside_another_cursors_selection(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "abc\nxyz", "rust", false);
    e.update(cx, |e, cx| {
        e.set_selected_range(1..5, cx);
        e.add_selection(0..0, cx);
    });
    cx.simulate_keystrokes("ctrl-d");
    assert_eq!(
        e.read_with(cx, |e, _| e.text().to_string()),
        "abc\nxbc\nxyz"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(e.read_with(cx, |e, _| e.text().to_string()), "abc\nxyz");
}

#[gpui::test]
fn duplicate_is_rebindable_without_exposing_the_outer_diff_shortcut(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "42", "json", false);
    cx.update(|_, cx| {
        let active = cx.global::<Active>();
        let mut changes = Overrides::new();
        let catalog = &active.catalog;
        let index = catalog
            .entries
            .iter()
            .position(|entry| {
                entry.scope == "CodeEditor" && entry.defaults.iter().any(|k| k == "ctrl-d")
            })
            .unwrap();
        assert!(catalog.conflicts(index, "ctrl-d", &changes, cx).is_empty());
        assert!(!catalog.conflicts(index, "ctrl-z", &changes, cx).is_empty());
        catalog.entries[index].set(vec!["ctrl-alt-shift-f9".into()], &mut changes);
        apply_with(changes, |_| Ok(()), cx).unwrap();
    });
    cx.simulate_keystrokes("ctrl-d ctrl-/");
    assert_eq!(e.read_with(cx, |e, _| e.text().to_string()), "42");
    cx.simulate_keystrokes("ctrl-alt-shift-f9");
    assert_eq!(e.read_with(cx, |e, _| e.text().to_string()), "42\n42");
}

#[gpui::test]
fn readonly_editor_keeps_smart_home_but_ignores_write_actions(cx: &mut TestAppContext) {
    let (e, cx) = open(cx, "  a\nb", "java", true);
    e.update(cx, |e, cx| e.set_selected_range(3..3, cx));
    cx.simulate_keystrokes("home ctrl-d ctrl-/ alt-shift-down");
    e.read_with(cx, |e, _| {
        assert_eq!(e.selected_range(), 2..2);
        assert_eq!(e.text().to_string(), "  a\nb");
    });
}

#[gpui::test]
fn unified_diff_refuses_crossing_a_deleted_line_atomically(cx: &mut TestAppContext) {
    cx.update(gpui::component::init);
    cx.update(init);
    let file = DiffFile::from_sources(Some(("a", "fixed\nx\ny\n")), Some(("a", "x\ny\n"))).unwrap();
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let source = cx.new(|cx| EditorState::new(window, cx).default_value("x\ny\n"));
        let projection = UnifiedEditing::new(
            &file,
            DiffSide::Modified,
            source.clone(),
            Documents::default(),
            "rust",
            window,
            cx,
        );
        let view = cx.new(|_| View(projection.editor.clone(), false));
        state = Some((source, projection));
        Root::new(view, window, cx)
    });
    let (source, projection) = state.unwrap();
    let editor = projection.editor.clone();
    cx.run_until_parked();
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selected_range(0..8, cx);
        })
    });
    cx.simulate_keystrokes("ctrl-d ctrl-/ alt-shift-down");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text().to_string(), "fixed\nx\ny\n");
        assert_eq!(e.selected_range(), 0..8);
    });
    editor.update(cx, |e, cx| e.set_selected_range(6..10, cx));
    cx.simulate_keystrokes("ctrl-/");
    assert_eq!(
        source.read_with(cx, |e, _| e.text().to_string()),
        "// x\n// y\n"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source.read_with(cx, |e, _| e.text().to_string()), "x\ny\n");
}
