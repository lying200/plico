//! Local scopes from both search popups. Apply commits definitions; only OK changes the caller's selection.
use super::*;
use scanner::exclusions::{self, NamedScope, Pattern, Scopes};

#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
mod tree;
mod view;

pub(super) struct Editor {
    owner: WeakEntity<Panel>,
    root: PathBuf,
    files_only: bool,
    saved: Scopes,
    draft: Scopes,
    current: Option<usize>,
    pub(super) naming: Option<Entity<InputState>>,
    pub(super) name: Entity<InputState>,
    pub(super) input: Entity<InputState>,
    list_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    tree: tree::Tree,
    error: Option<String>,
}

impl Panel {
    pub(super) fn edit_scope(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.scope_editor.is_some() {
            return;
        }
        let owner = cx.entity().downgrade();
        let saved = match Scopes::load(&self.root) {
            Ok(saved) => saved,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let selected = self
            .scopes
            .selected(self.files_only)
            .and_then(|name| saved.items.iter().position(|item| item.name == name))
            .unwrap_or(0);
        let editor = cx.new(|cx| {
            let name = cx.new(|cx| InputState::new(w, cx));
            let input = cx.new(|cx| InputState::new(w, cx));
            for field in [&name, &input] {
                cx.subscribe(field, |s: &mut Editor, field, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change)
                        && let Some(i) = s.current
                    {
                        let value = field.read(cx).value().to_string();
                        s.error = None;
                        if field == s.input {
                            s.draft.items[i].pattern = value;
                            s.recount(cx);
                            s.preview(cx);
                        } else if s
                            .draft
                            .items
                            .iter()
                            .enumerate()
                            .any(|(n, item)| n != i && item.name == value)
                        {
                            // Do not temporarily redirect the other picker's selection while typing.
                            s.error = Some(t("Scope name must be unique").into());
                        } else {
                            s.draft.rename(i, value);
                        }
                    }
                    cx.notify();
                })
                .detach();
            }
            Editor {
                owner: owner.clone(),
                root: self.root.clone(),
                files_only: self.files_only,
                draft: saved.clone(),
                saved,
                current: None,
                naming: None,
                name,
                input,
                list_focus: cx.focus_handle(),
                list_scroll: UniformListScrollHandle::new(),
                tree: tree::Tree::new(cx),
                error: None,
            }
        });
        editor.update(cx, |s, cx| s.select(selected, w, cx));
        let focus = editor.read(cx).list_focus.clone();
        self.scope_editor = Some(editor.clone());
        w.open_dialog(cx, move |dialog, w, _| {
            let owner = owner.clone();
            let confirm = editor.clone();
            dialog
                .w(px(
                    (w.viewport_size().width.as_f32() - 30.).clamp(340., 800.)
                ))
                .p_0()
                .rounded(px(3.))
                .centered(true)
                .overlay_closable(false)
                .close_button(false)
                .child(editor.clone())
                .on_ok(move |_, _, cx| confirm.update(cx, |s, cx| s.save(true, cx)))
                .on_close(move |_, _, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        if let Some(editor) = s.scope_editor.take() {
                            editor.read(cx).stop();
                        }
                    });
                })
        });
        focus.focus(w, cx);
    }
}

impl Editor {
    fn select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.tree.clear_selection();
        self.current = self.draft.items.get(index).map(|_| index);
        self.recount(cx);
        if let Some(item) = self.draft.items.get(index) {
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
            self.name
                .update(cx, |s, cx| s.set_value(item.name.clone(), w, cx));
            self.input
                .update(cx, |s, cx| s.set_value(item.pattern.clone(), w, cx));
            self.preview(cx);
            if !self.tree.started {
                self.toggle_dir(PathBuf::new(), cx);
            }
        }
        cx.notify();
    }

    fn unique_name(&self) -> String {
        let base = t("Unnamed");
        (0..)
            .map(|n| {
                if n == 0 {
                    base.to_owned()
                } else {
                    format!("{base}{n}")
                }
            })
            .find(|v| !self.draft.items.iter().any(|item| &item.name == v))
            .unwrap()
    }

    fn add(&mut self, name: String, pattern: String, w: &mut Window, cx: &mut Context<Self>) {
        let next = self.draft.items.len();
        self.draft.items.push(NamedScope { name, pattern });
        self.select(next, w, cx);
        self.list_focus.focus(w, cx);
    }

    fn new_scope(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.naming.is_some() || self.draft.items.len() >= 64 {
            return;
        }
        let input = cx.new(|cx| InputState::new(w, cx).default_value(self.unique_name()));
        let field = input.clone();
        self.naming = Some(input.clone());
        let owner = cx.entity().downgrade();
        w.open_dialog(cx, move |dialog, _, cx| {
            let owner = owner.clone();
            let close = owner.clone();
            let value = field.read(cx).value();
            let duplicate = owner.upgrade().is_some_and(|s| {
                s.read(cx)
                    .draft
                    .items
                    .iter()
                    .any(|v| v.name == value.trim())
            });
            let disabled = value.trim().is_empty() || duplicate;
            let submit = owner.clone();
            dialog
                .centered(true)
                .w(px(404.))
                .overlay_closable(false)
                .title(t("Add New Scope"))
                .child(
                    h_flex()
                        .items_start()
                        .gap_3()
                        .child(
                            div()
                                .size(px(24.))
                                .rounded_full()
                                .bg(rgb(0x548af7))
                                .text_center()
                                .line_height(px(24.))
                                .text_color(rgb(0xffffff))
                                .child("i"),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_2()
                                .child(t("Name"))
                                .child(Input::new(&field))
                                .when(duplicate, |v| {
                                    v.child(
                                        div()
                                            .text_color(rgb(crate::ui_theme::palette(cx).error))
                                            .child(t("Scope name must be unique")),
                                    )
                                })
                                .capture_action(move |_: &Enter, w, cx| {
                                    cx.stop_propagation();
                                    if submit
                                        .update(cx, |s, cx| s.confirm_name(w, cx))
                                        .unwrap_or(false)
                                    {
                                        w.close_dialog(cx);
                                    }
                                }),
                        ),
                )
                .footer(crate::dialog_style::confirmation(
                    Button::new("scope-new-ok")
                        .primary()
                        .disabled(disabled)
                        .label(t("OK")),
                ))
                .on_ok(move |_, w, cx| {
                    owner
                        .update(cx, |s, cx| s.confirm_name(w, cx))
                        .unwrap_or(false)
                })
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |s, _| s.naming = None);
                })
        });
        input.update(cx, |s, cx| {
            s.focus_handle(cx).focus(w, cx);
            s.select_all(w, cx);
        });
    }

    fn confirm_name(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(field) = self.naming.as_ref() else {
            return false;
        };
        let name = field.read(cx).value().trim().to_owned();
        if name.is_empty() || self.draft.items.iter().any(|v| v.name == name) {
            return false;
        }
        self.naming = None;
        self.add(name, String::new(), w, cx);
        true
    }

    fn duplicate(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.draft.items.len() >= 64 {
            return;
        }
        if let Some(index) = self.current {
            self.add(
                self.unique_name(),
                self.draft.items[index].pattern.clone(),
                w,
                cx,
            );
        }
    }

    fn remove(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.current {
            self.draft.remove(index);
            self.select(index.min(self.draft.items.len().saturating_sub(1)), w, cx);
            self.list_focus.focus(w, cx);
        }
    }

    fn step(&mut self, up: bool, reorder: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.current else { return };
        let next = if up {
            index.saturating_sub(1)
        } else {
            (index + 1).min(self.draft.items.len() - 1)
        };
        if reorder {
            self.draft.items.swap(index, next);
        }
        self.select(next, w, cx);
        self.list_focus.focus(w, cx);
    }

    fn save(&mut self, select: bool, cx: &mut Context<Self>) -> bool {
        let Some(owner) = self.owner.upgrade() else {
            return false;
        };
        if owner.read(cx).scope_editor.as_ref() != Some(&cx.entity()) {
            return false;
        }
        if self.current.is_some_and(|i| {
            self.name.read(cx).value().as_ref() != self.draft.items[i].name.as_str()
        }) {
            self.error = Some(t("Scope name must be unique").into());
            cx.notify();
            return false;
        }
        let mut updated = self.draft.clone();
        if select {
            updated.select(
                self.files_only,
                self.current.map(|i| self.draft.items[i].name.clone()),
            );
        }
        if let Err(error) = updated.save(&self.root) {
            self.error = Some(error);
            cx.notify();
            return false;
        }
        self.error = None;
        self.saved = updated.clone();
        self.draft = updated;
        owner.update(cx, |s, cx| s.scope_changed(cx));
        cx.notify();
        true
    }

    fn finish(&mut self, confirm: bool, w: &mut Window, cx: &mut Context<Self>) {
        if confirm && !self.save(true, cx) {
            return;
        }
        self.stop();
        let _ = self.owner.update(cx, |s, _| s.scope_editor = None);
        w.close_dialog(cx);
    }

    pub(super) fn stop(&self) {
        self.tree.stop();
    }
}
