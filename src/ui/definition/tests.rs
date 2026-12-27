extern crate gpui_kit as gpui;

use super::*;
use core::prelude::v1::test;
use gpui::component::Root;
use std::{fs, path::Path};

fn repo(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("plico-definition-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["init", "--bare", "remote.git"]);
    git(&root, &["remote", "add", "origin", "remote.git"]);
    fs::write(
        root.join("main.rs"),
        "fn main() {\n    helper();\n    local();\n}\nfn local() {}\n",
    )
    .unwrap();
    fs::write(root.join("工具.rs"), "// v1\npub fn helper() {}\n").unwrap();
    git(&root, &["add", "main.rs", "工具.rs"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-m",
            "Add definitions",
        ],
    );
    root
}

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = std::process::Command::new("git");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x08000000);
    let output = cmd.current_dir(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn historical_resolution_never_uses_working_files() {
    let root = repo("snapshot");
    let revision = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("工具.rs"), "fn changed() {}\n").unwrap();
    fs::write(root.join("new.rs"), "fn helper() {}\n").unwrap();
    let token = Cancel::default();
    let request = Request {
        root: root.clone(),
        path: "main.rs".into(),
        scope: Scope::Revision(revision.clone()),
        text: fs::read_to_string(root.join("main.rs")).unwrap(),
        offset: 18,
        drafts: Default::default(),
    };
    let matches = lookup::resolve(request, &token).unwrap();
    assert_eq!(matches.targets.len(), 1);
    let target = &matches.targets[0];
    assert_eq!(target.path, Path::new("工具.rs"));
    assert_eq!(target.line, 1);
    let text = lookup::snapshot(&root, &revision, &target.path, &token).unwrap();
    assert!(text.contains("pub fn helper()"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn historical_alias_uses_the_pinned_blob_and_reports_partial_candidates() {
    let root = repo("historical-alias");
    let source = "use tools::load as fetch;\nfn run() { fetch(); }\n";
    fs::write(root.join("main.rs"), source).unwrap();
    fs::write(
        root.join("tools.rs"),
        "pub fn fetch() {}\npub fn load() {}\n",
    )
    .unwrap();
    fs::write(root.join("hidden.rs"), b"fn load() {}\0").unwrap();
    git(&root, &["add", "main.rs", "tools.rs", "hidden.rs"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-m",
            "Snapshot with an unreadable source",
        ],
    );
    let revision = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("tools.rs"), "pub fn load() {}\n").unwrap();
    fs::remove_file(root.join("hidden.rs")).unwrap();
    let result = lookup::resolve(
        Request {
            root: root.clone(),
            path: "main.rs".into(),
            scope: Scope::Revision(revision),
            text: source.into(),
            offset: source.find("fetch()").unwrap(),
            drafts: Default::default(),
        },
        &Cancel::default(),
    )
    .unwrap();
    assert_eq!(result.targets.len(), 1);
    assert_eq!(result.targets[0].path, Path::new("tools.rs"));
    assert_eq!(result.targets[0].line, 1);
    assert!(result.choose && result.incomplete);
    fs::remove_dir_all(root).unwrap();
}

fn editor_case(
    cx: &mut gpui::TestAppContext,
    name: &str,
    case: impl FnOnce(&mut gpui::VisualTestContext, Entity<Review>, Entity<EditorState>),
) {
    let root = repo(name);
    cx.update(gpui::component::init);
    cx.update(crate::ui::init);
    let mut review = None;
    let (_, cx) = cx.add_window_view(|w, cx| {
        let view = cx.new(|cx| Review::new(root.clone(), 100, None, w, cx));
        review = Some(view.clone());
        Root::new(view, w, cx)
    });
    let review = review.unwrap();
    cx.run_until_parked();
    cx.update(|w, cx| {
        review.update(cx, |s, cx| {
            s.navigate_project_file(root.clone(), "main.rs".into(), None, false, w, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|w, cx| {
        let _ = w.draw(cx);
    });
    cx.run_until_parked();
    let editor = review.read_with(cx, |s, cx| {
        s.file_tabs[0].read(cx).definition_editor().unwrap()
    });
    cx.update(|w, cx| {
        editor.update(cx, |e, cx| {
            e.set_cursor_position(Position::new(2, 6), w, cx);
            e.focus_handle(cx).focus(w, cx);
        })
    });
    case(cx, review, editor);
    fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn ctrl_b_on_declaration_opens_calls_and_enter_visits_the_selected_call(
    cx: &mut gpui::TestAppContext,
) {
    editor_case(cx, "calls", |cx, review, editor| {
        cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.set_value(
                    "fn local() {}\nfn main() {\n    local();\n    local();\n}\n",
                    w,
                    cx,
                );
                e.set_cursor_position(Position::new(0, 5), w, cx);
            })
        });
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
            let menu = review
                .read(cx)
                .adjacent_menu
                .as_ref()
                .expect("calls picker");
            assert!(menu.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(editor.read(cx).cursor_position(), Position::new(0, 5));
        });
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(review.read(cx).adjacent_menu.is_none());
            assert_eq!(editor.read(cx).cursor_position(), Position::new(3, 4));
            assert!(editor.read(cx).focus_handle(cx).is_focused(w));
        });
    });
}

#[gpui::test]
fn typescript_import_and_call_can_return_to_a_released_preview(cx: &mut gpui::TestAppContext) {
    editor_case(cx, "ts-return", |cx, review, _| {
        let root = review.read_with(cx, |s, _| s.repo.path.clone());
        let caller = Path::new("runtime/applyVariableBindings.test.ts");
        let module = Path::new("runtime/applyVariableBindings.ts");
        fs::create_dir(root.join("runtime")).unwrap();
        let mut lines = vec![""; 49];
        lines[4] = "import { applyVariableBindings } from './applyVariableBindings';";
        lines[31] = "describe('applyVariableBindings', () => {";
        lines[38] = "    applyVariableBindings(document);";
        lines[47] = "    applyVariableBindings(document);";
        lines[48] = "});";
        fs::write(root.join(caller), lines.join("\n")).unwrap();
        fs::write(
            root.join(module),
            format!(
                "{}export function applyVariableBindings(doc: Document, within?: Element): void {{}}",
                "\n".repeat(174)
            ),
        )
        .unwrap();
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|w, cx| {
                let _ = w.draw(cx);
            });
            cx.run_until_parked();
        };
        let check = |cx: &mut gpui::VisualTestContext, path: &Path, pos| {
            settle(cx);
            review.read_with(cx, |s, cx| {
                let tab = s.file_tabs[s.active_file_index().unwrap()].read(cx);
                assert_eq!(tab.path, path);
                assert!(!tab.preview);
                assert_eq!(
                    tab.definition_editor().unwrap().read(cx).cursor_position(),
                    pos
                );
            });
        };
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.file_preview = true;
                s.open_project_file(caller.to_owned(), true, w, cx);
            })
        });
        settle(cx);
        for position in [Position::new(4, 12), Position::new(38, 7)] {
            cx.update(|w, cx| {
                let s = review.read(cx);
                let tab = s.file_tabs[s.active_file_index().unwrap()].read(cx);
                assert_eq!(tab.path, caller);
                let editor = tab.definition_editor().unwrap();
                editor.update(cx, |e, cx| {
                    e.set_cursor_position(position, w, cx);
                    e.focus_handle(cx).focus(w, cx);
                });
            });
            cx.simulate_keystrokes("ctrl-b");
            check(cx, module, Position::new(174, 16));
            review.read_with(cx, |s, _| assert!(s.documents.get(&root, caller).is_none()));
            cx.simulate_keystrokes("ctrl-b");
            settle(cx);
            review.read_with(cx, |s, _| assert!(s.adjacent_menu.is_some()));
            cx.simulate_keystrokes("down enter");
            check(cx, caller, Position::new(47, 4));
            cx.simulate_keystrokes("ctrl-alt-left");
            check(cx, module, Position::new(174, 16));
            cx.simulate_keystrokes("ctrl-alt-left");
            check(cx, caller, position);
        }
    });
}

#[gpui::test]
fn ctrl_click_after_a_distant_line_jump_hits_visible_text(cx: &mut gpui::TestAppContext) {
    use gpui::EntityInputHandler as _;
    editor_case(cx, "tail", |cx, _, editor| {
        let source = format!(
            "fn local() {{}}\nfn main() {{\n{}    local();\n}}\n",
            "// 跨文件排版验证 🦀\n".repeat(477)
        );
        let index = source[..source.rfind("local").unwrap() + 2]
            .encode_utf16()
            .count();
        cx.update(|w, cx| editor.update(cx, |e, cx| e.set_value(source, w, cx)));
        cx.run_until_parked();
        cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.set_cursor_position(Position::new(479, 0), w, cx)
            });
        });
        // Resolve the caret jump first, then lay out its new visible rows.
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|w, cx| {
                let _ = w.draw(cx);
            });
        }
        let hit = cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                let viewport = e.input_bounds();
                let content = e.text_bounds().unwrap();
                let hit = e
                    .bounds_for_range(index..index + 1, content, w, cx)
                    .unwrap()
                    .center();
                assert!(viewport.contains(&hit) && !content.contains(&hit));
                assert_eq!(e.character_index_for_point(hit, w, cx), Some(index));
                for x in [viewport.left() + px(1.), viewport.right() + px(1.)] {
                    assert_eq!(e.character_index_for_point(point(x, hit.y), w, cx), None);
                }
                hit
            })
        });
        let ctrl = gpui::Modifiers {
            control: true,
            ..Default::default()
        };
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
        };
        let check_link = |cx: &mut gpui::VisualTestContext, visible: bool| {
            editor.read_with(cx, |state, _| {
                let text = state.text().to_string();
                assert_eq!(
                    state.navigation_link().map(|range| &text[range.clone()]),
                    visible.then_some("local")
                );
                assert_eq!(state.cursor_position(), Position::new(479, 0));
            });
        };
        cx.simulate_mouse_move(hit, None, Default::default());
        cx.simulate_modifiers_change(ctrl);
        settle(cx);
        check_link(cx, true);
        cx.simulate_modifiers_change(Default::default());
        settle(cx);
        check_link(cx, false);
        cx.simulate_mouse_move(hit, None, ctrl);
        settle(cx);
        check_link(cx, true);
        cx.simulate_mouse_move(point(px(0.), hit.y), None, ctrl);
        settle(cx);
        check_link(cx, false);
        cx.simulate_mouse_down(hit, MouseButton::Left, ctrl);
        cx.simulate_mouse_up(hit, MouseButton::Left, ctrl);
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor_position(), Position::new(0, 3))
        });
    });
}

#[gpui::test]
fn key_jump_back_and_cancel_restore_the_original_editor(cx: &mut gpui::TestAppContext) {
    editor_case(cx, "focus", |cx, review, editor| {
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor_position(), Position::new(4, 3))
        });
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor_position(), Position::new(2, 6))
        });
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                assert!(s.go_to_definition(None, w, cx));
                assert!(s.dismiss_definition(cx));
            })
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor_position(), Position::new(2, 6))
        });
    });
}

#[gpui::test]
fn late_lookup_cannot_override_cursor_or_replaced_text(cx: &mut gpui::TestAppContext) {
    editor_case(cx, "late", |cx, review, editor| {
        for replace in [false, true] {
            let start = Position::new(2, 6);
            let expected = if replace { start } else { Position::new(1, 6) };
            cx.update(|w, cx| {
                editor.update(cx, |e, cx| e.set_cursor_position(start, w, cx));
                review.update(cx, |s, cx| assert!(s.go_to_definition(None, w, cx)));
                // Same event loop turn: the background answer cannot have been delivered yet.
                editor.update(cx, |e, cx| {
                    if replace {
                        e.set_value(
                            "fn main() {\n    helper();\n    other();\n}\nfn other() {}\n",
                            w,
                            cx,
                        );
                    }
                    e.set_cursor_position(expected, w, cx);
                });
            });
            cx.run_until_parked();
            editor.read_with(cx, |e, _| assert_eq!(e.cursor_position(), expected));
        }
    });
}

#[gpui::test]
fn unsaved_insert_and_undo_recompute_definition_positions(cx: &mut gpui::TestAppContext) {
    editor_case(cx, "undo", |cx, _, editor| {
        let place = |cx: &mut gpui::VisualTestContext, line, column| {
            cx.update(|w, cx| {
                editor.update(cx, |e, cx| {
                    e.set_cursor_position(Position::new(line, column), w, cx)
                })
            });
        };
        place(cx, 4, 0);
        cx.simulate_input("\n");
        for line in [5, 4] {
            place(cx, 2, 6);
            cx.simulate_keystrokes("ctrl-b");
            cx.run_until_parked();
            editor.read_with(cx, |e, _| {
                assert_eq!(e.cursor_position(), Position::new(line, 3))
            });
            cx.simulate_keystrokes("ctrl-alt-left");
            cx.run_until_parked();
            editor.read_with(cx, |e, _| {
                assert_eq!(e.cursor_position(), Position::new(2, 6))
            });
            if line == 5 {
                cx.simulate_keystrokes("ctrl-z");
                cx.run_until_parked();
                editor.read_with(cx, |e, _| {
                    assert_eq!(
                        e.text().to_string(),
                        "fn main() {\n    helper();\n    local();\n}\nfn local() {}\n"
                    )
                });
            }
        }
    });
}

#[gpui::test]
fn cross_file_uses_live_target_and_rejects_late_target_edits(cx: &mut gpui::TestAppContext) {
    use gpui::EntityInputHandler as _;
    editor_case(cx, "live", |cx, review, editor| {
        let root = review.read_with(cx, |s, _| s.repo.path.clone());
        let path = Path::new("工具.rs");
        let original = fs::read(root.join(path)).unwrap();
        let doc = cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.documents.get_or_create(
                    root.clone(),
                    path.to_owned(),
                    plico::file_document::Document::new(original.clone()).unwrap(),
                    |text, cx| cx.new(|cx| EditorState::new(w, cx).default_value(text.to_owned())),
                    cx,
                )
            })
        });
        let target = doc.read_with(cx, |d, _| d.editor.clone());
        cx.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.set_cursor_position(Position::new(1, 6), w, cx)
            });
            review.update(cx, |s, cx| assert!(s.go_to_definition(None, w, cx)));
            target.update(cx, |e, cx| {
                e.replace_text_in_range(Some(0..0), "// 草稿\n", w, cx)
            });
        });
        cx.run_until_parked();
        review.read_with(cx, |s, _| {
            assert_eq!(s.file_tabs.len(), 1);
            assert_eq!(
                s.definition.notice.map(|n| n.1),
                Some("Declaration changed. Try again.")
            );
        });
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
        });
        cx.run_until_parked();
        review.read_with(cx, |s, cx| {
            let tab = s.file_tabs[s.active_file_index().unwrap()].read(cx);
            assert_eq!(tab.path, path);
            assert_eq!(tab.definition_editor(), Some(target.clone()));
            assert_eq!(target.read(cx).cursor_position(), Position::new(2, 7));
        });
        assert_eq!(fs::read(root.join(path)).unwrap(), original);
        cx.simulate_keystrokes("ctrl-alt-left");
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.cursor_position(), Position::new(1, 6))
        });
    });
}
