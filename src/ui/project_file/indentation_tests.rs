extern crate gpui_kit as gpui;

use gpui::component::{
    Root,
    input::{Editor, EditorState, TabSize},
};
use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler, IntoElement, Render, TestAppContext,
    Window,
};

struct Probe(Entity<EditorState>);

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Editor::new(&self.0)
    }
}

fn with_editor(
    cx: &mut TestAppContext,
    lang: &str,
    tab: TabSize,
    text: &str,
    run: impl FnOnce(Entity<EditorState>, &mut gpui::VisualTestContext),
) {
    cx.update(gpui::component::init);
    let mut editor = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let state = cx.new(|cx| {
            EditorState::new(w, cx)
                .language(lang.to_owned())
                .tab_size(tab)
                .default_value(text.to_owned())
        });
        editor = Some(state.clone());
        let view = cx.new(|_| Probe(state));
        Root::new(view, w, cx)
    });
    let editor = editor.unwrap();
    cx.update(|w, cx| editor.update(cx, |e, cx| e.focus(w, cx)));
    cx.run_until_parked();
    run(editor, cx);
}

const TWO: TabSize = TabSize {
    tab_size: 2,
    hard_tabs: false,
};

#[gpui::test]
fn indent_excludes_the_next_line_and_preserves_reversed_line_selection(cx: &mut TestAppContext) {
    let text = "  foo();\n  bar();\n";
    with_editor(cx, "typescript", TWO, text, |editor, cx| {
        editor.update(cx, |e, cx| {
            e.set_selected_range_with_direction(0..9, true, cx)
        });
        cx.simulate_keystrokes("tab");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), "    foo();\n  bar();\n");
            assert_eq!(e.selected_range(), 0..11);
            assert_eq!(e.cursor(), 0);
        });
        cx.simulate_keystrokes("shift-tab");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), text);
            assert_eq!(e.selected_range(), 0..9);
            assert_eq!(e.cursor(), 0);
        });
    });
}

#[gpui::test]
fn mixed_block_outdent_is_atomic_and_guarded(cx: &mut TestAppContext) {
    let text = " a\n  中\n\tb\nend";
    with_editor(cx, "rust", TWO, text, |editor, cx| {
        let selected = 0..text.find("end").unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(selected.clone(), cx));
        cx.simulate_keystrokes("shift-tab");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), "a\n中\nb\nend");
            assert_eq!(e.selected_range(), 0.."a\n中\nb\n".len());
        });
        cx.simulate_keystrokes("ctrl-z");
        editor.update(cx, |e, _| {
            assert_eq!(e.text().to_string(), text);
            assert_eq!(e.selected_range(), selected);
            e.set_edit_guard(|_, _, _| false);
        });
        cx.simulate_keystrokes("tab");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), text);
            assert_eq!(e.selected_range(), selected);
        });
    });
}

#[gpui::test]
fn tab_stops_use_columns_and_backspace_only_eats_leading_spaces(cx: &mut TestAppContext) {
    let text = "   x  y\n中";
    with_editor(cx, "typescript", TWO, text, |editor, cx| {
        editor.update(cx, |e, cx| e.set_selected_range(3..3, cx));
        cx.simulate_keystrokes("tab");
        assert_eq!(editor.read_with(cx, |e, _| e.cursor()), 4);
        cx.simulate_keystrokes("backspace");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor(), 2);
            assert_eq!(e.text().to_string(), "  x  y\n中");
        });
        editor.update(cx, |e, cx| e.set_selected_range(5..5, cx));
        cx.simulate_keystrokes("backspace");
        assert_eq!(
            editor.read_with(cx, |e, _| e.text().to_string()),
            "  x y\n中"
        );
        editor.update(cx, |e, cx| {
            let end = e.text().len();
            e.set_selected_range(end..end, cx);
            e.add_selection(0..0, cx);
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(
            editor.read_with(cx, |e, _| e.text().to_string()),
            "    x y\n中 "
        );
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(
            editor.read_with(cx, |e, _| e.text().to_string()),
            "  x y\n中"
        );
    });
}

#[gpui::test]
fn outdent_keeps_partial_tab_width_and_merges_coincident_carets(cx: &mut TestAppContext) {
    with_editor(cx, "typescript", TWO, "\tx\n  y", |editor, cx| {
        editor.update(cx, |e, cx| {
            e.set_display_tab_width(4, cx);
            e.set_selected_range(1..1, cx);
            e.add_selection(3..3, cx);
            e.add_selection(5..5, cx);
        });
        cx.simulate_keystrokes("shift-tab");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), "  x\ny");
        });
        cx.simulate_input("z");
        assert_eq!(
            editor.read_with(cx, |e, _| e.text().to_string()),
            "  zx\nzy"
        );
    });
}

#[gpui::test]
fn tab_during_composition_preserves_the_pending_replacement(cx: &mut TestAppContext) {
    with_editor(cx, "typescript", TWO, "", |editor, cx| {
        cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(Some(0..0), "中", Some(1..1), w, cx);
            });
        });
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.replace_text_in_range(None, "中文", w, cx);
            });
        });
        assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), "中文");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(editor.read_with(cx, |e, _| e.text().len()), 0);
    });
}

#[gpui::test]
fn tab_aligns_after_a_literal_tab_across_rope_chunks(cx: &mut TestAppContext) {
    let text = format!("first\nx\t{}中", "ab".repeat(1024));
    with_editor(cx, "typescript", TWO, &text, |editor, cx| {
        editor.update(cx, |e, cx| {
            e.set_display_tab_width(4, cx);
            e.set_selected_range(text.len()..text.len(), cx);
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(editor.read_with(cx, |e, _| e.cursor()), text.len() + 1);
    });
}

#[gpui::test]
fn enter_between_spaced_braces_keeps_the_tab_style_and_one_undo(cx: &mut TestAppContext) {
    let text = "\tvoid run() {  }";
    let tabs = TabSize {
        tab_size: 4,
        hard_tabs: true,
    };
    with_editor(cx, "java", tabs, text, |editor, cx| {
        let caret = text.len() - 2;
        editor.update(cx, |e, cx| e.set_selected_range(caret..caret, cx));
        cx.simulate_keystrokes("enter");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), "\tvoid run() {\n\t\t\n\t}");
            assert_eq!(e.cursor(), "\tvoid run() {\n\t\t".len());
        });
        cx.simulate_keystrokes("ctrl-z");
        editor.update(cx, |e, _| {
            assert_eq!(e.text().to_string(), text);
            assert_eq!(e.cursor(), caret);
            e.set_edit_guard(|_, _, _| false);
        });
        cx.simulate_keystrokes("enter");
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text().to_string(), text);
            assert_eq!(e.cursor(), caret);
        });
    });
}

#[gpui::test]
fn enter_uses_code_before_trailing_comments_and_ignores_literal_openers(cx: &mut TestAppContext) {
    with_editor(cx, "typescript", TWO, "", |editor, cx| {
        for (input, expected) in [
            ("  if (ok) { // note|", "  if (ok) { // note\n    "),
            ("  // if (ok) {|", "  // if (ok) {\n  "),
            ("  const a = '{|}';", "  const a = '{\n  }';"),
            ("    fn();|}", "    fn();\n  }"),
            ("  |  x", "  \n    x"),
        ] {
            let caret = input.find('|').unwrap();
            cx.update(|w, cx| {
                editor.update(cx, |e, cx| {
                    e.set_value(input.replace('|', ""), w, cx);
                    e.set_selected_range(caret..caret, cx);
                })
            });
            cx.simulate_keystrokes("enter");
            assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), expected);
        }
    });
}

#[gpui::test]
fn python_enter_after_colon_with_a_trailing_comment(cx: &mut TestAppContext) {
    let text = "    if True: # note";
    with_editor(
        cx,
        "python",
        TabSize {
            tab_size: 4,
            hard_tabs: false,
        },
        text,
        |editor, cx| {
            editor.update(cx, |e, cx| e.set_selected_range(text.len()..text.len(), cx));
            cx.simulate_keystrokes("enter");
            assert_eq!(
                editor.read_with(cx, |e, _| e.text().to_string()),
                "    if True: # note\n        "
            );
        },
    );
}

#[gpui::test]
fn paste_adds_only_the_anchor_indent_preserving_relative_indents_and_undo(cx: &mut TestAppContext) {
    let text = "  foo\nnext";
    with_editor(cx, "typescript", TWO, text, |editor, cx| {
        for (input, expected) in [
            (
                "if (ok) {\r\n  bar();\r\n}",
                "  if (ok) {\n    bar();\n  }\nnext",
            ),
            (
                "    {\n      foo\n    }",
                "      {\n        foo\n      }\nnext",
            ),
            ("a\n\nb\n", "  a\n\n  b\n\nnext"),
            ("call", "  call\nnext"),
        ] {
            editor.update(cx, |e, cx| e.set_selected_range(2..5, cx));
            cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(input.into())));
            cx.simulate_keystrokes("ctrl-v");
            assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), expected);
            cx.simulate_keystrokes("ctrl-z");
            assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), text);
        }
    });
}

#[gpui::test]
fn paste_protects_literal_contents_but_indents_code_after_closed_strings(cx: &mut TestAppContext) {
    let text = "  foo\nnext";
    with_editor(cx, "typescript", TWO, text, |editor, cx| {
        for (language, input, expected) in [
            ("typescript", "const s = `a\n  b`;", None),
            ("javascript", "call();\nconst s = `a\\`\nb`;", None),
            ("python", "s = \"\"\"a\nb\"\"\"", None),
            ("python", "s = f'''{a}\n\tb'''", None),
            ("bash", "cat <<'END'\nhello\nEND", None),
            ("bash", "s='a\nb'", None),
            ("rust", "let s = r##\"a\"\nb\"##;", None),
            ("rust", "let s = \"a\nb\";", None),
            ("typescript", "log(`ok`);\nf();", Some("log(`ok`);\n  f();")),
            ("python", "s = '你好'\nf()", Some("s = '你好'\n  f()")),
            ("bash", "echo \"ok\"\nls", Some("echo \"ok\"\n  ls")),
            ("rust", "f(\"ok\");\ng();", Some("f(\"ok\");\n  g();")),
        ] {
            editor.update(cx, |e, cx| {
                e.set_highlighter(language, cx);
                e.set_selected_range(2..5, cx);
            });
            cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(input.into())));
            cx.simulate_keystrokes("ctrl-v");
            let pasted = expected.unwrap_or(input);
            editor.read_with(cx, |e, _| {
                assert_eq!(
                    e.text().to_string(),
                    format!("  {pasted}\nnext"),
                    "{language}"
                );
                assert_eq!(e.cursor(), 2 + pasted.len());
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |e, _| {
                assert_eq!(e.text().to_string(), text);
                assert_eq!(e.selected_range(), 2..5);
            });
        }
    });
}
