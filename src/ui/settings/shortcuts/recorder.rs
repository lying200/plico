//! A focused modal recorder owns a temporary interceptor. A normal key-down
//! listener is too late: an existing GPUI binding may already have executed.
use super::*;
use crate::keymap::DOUBLE_SHIFT;
use gpui_kit::component::checkbox::Checkbox;
use std::time::{Duration, Instant};

pub(super) fn open(
    panel: &mut Panel,
    target: Option<(usize, Option<usize>)>,
    w: &mut Window,
    cx: &mut Context<Panel>,
) {
    let owner = cx.entity().downgrade();
    let focus = cx.focus_handle();
    let focus_after_open = focus.clone();
    let window_id = w.window_handle().window_id();
    let draft = cx.new(|cx: &mut Context<Recorder>| {
        let weak = cx.entity().downgrade();
        let field = focus.clone();
        let input = cx.intercept_keystrokes(move |e, w, cx| {
            if w.window_handle().window_id() == window_id && field.is_focused(w) {
                w.prevent_default();
                cx.stop_propagation();
                let _ = weak.update(cx, |s, cx| s.record(&e.keystroke, w, cx));
            }
        });
        Recorder {
            owner,
            catalog: panel.catalog.clone(),
            changes: panel.changes.clone(),
            target,
            first: None,
            second: None,
            chord: false,
            second_active: false,
            shift: None,
            focus,
            _input: input,
        }
    });
    panel.recorder = Some(draft.downgrade());
    w.open_dialog(cx, move |dialog, w, _| {
        let title = if target.is_some() {
            text(("Keyboard Shortcut", "键盘快捷键"))
        } else {
            text(("Find Shortcut", "按快捷键查找"))
        };
        dialog
            .title(title)
            .centered(true)
            .keyboard(false)
            .overlay_closable(false)
            .w(px(456.).min(w.viewport_size().width - px(24.)))
            .child(draft.clone())
    });
    focus_after_open.focus(w, cx);
}

pub(super) struct Recorder {
    owner: WeakEntity<Panel>,
    catalog: Rc<Catalog>,
    changes: Overrides,
    target: Option<(usize, Option<usize>)>,
    first: Option<String>,
    second: Option<String>,
    chord: bool,
    second_active: bool,
    shift: Option<Instant>,
    focus: FocusHandle,
    _input: Subscription,
}

impl Recorder {
    fn set(&mut self, key: String, cx: &mut Context<Self>) {
        self.shift = None;
        if key == DOUBLE_SHIFT {
            self.chord = false;
            self.second_active = false;
            self.second = None;
        }
        if self.second_active && self.chord {
            self.second = Some(key);
        } else {
            self.first = Some(key);
            self.second_active = self.chord;
        }
        cx.notify();
    }
    fn record(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        if key.key == "shift" {
            let now = Instant::now();
            if self
                .shift
                .take()
                .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(300))
            {
                self.set(DOUBLE_SHIFT.to_owned(), cx);
            } else {
                self.shift = Some(now);
            }
            return;
        }
        self.shift = None;
        if key.modifiers == Modifiers::default() {
            match key.key.as_str() {
                "escape" => {
                    w.close_dialog(cx);
                    return;
                }
                "enter" if self.first.is_some() => {
                    if self.conflicts(cx).is_empty() {
                        self.finish(false, w, cx);
                    }
                    return;
                }
                "alt" | "control" | "platform" | "function" => return,
                _ => {}
            }
        }
        let recorded =
            KeybindingKeystroke::new_with_mapper(key.clone(), false, cx.keyboard_mapper().as_ref())
                .unparse();
        if keymap::valid_shortcut(&recorded) {
            self.set(recorded, cx);
        }
    }
    fn value(&self) -> Option<String> {
        let first = self.first.as_ref()?;
        if self.chord {
            Some(format!("{first} {}", self.second.as_ref()?))
        } else {
            Some(first.clone())
        }
    }
    fn conflicts(&self, cx: &App) -> Vec<(usize, String)> {
        let (Some((index, _)), Some(value)) = (self.target, self.value()) else {
            return vec![];
        };
        self.catalog.conflicts(index, &value, &self.changes, cx)
    }
    fn issue(&self, cx: &App) -> Option<&'static str> {
        let (index, replace) = self.target?;
        let entry = &self.catalog.entries[index];
        let value = self.value()?;
        if value == DOUBLE_SHIFT {
            if !entry.allows_gesture() {
                return Some(text((
                    "Double Shift is reserved for Search Everywhere.",
                    "双 Shift 仅用于随处搜索。",
                )));
            }
        } else if entry.blocks_text_input(&value) {
            return Some(text((
                "Add Ctrl or Alt to avoid intercepting text input.",
                "请加上 Ctrl 或 Alt，以免拦截文本输入。",
            )));
        }
        if entry
            .keys(&self.changes)
            .iter()
            .enumerate()
            .any(|(i, k)| Some(i) != replace && keymap::collides(&value, k, cx))
        {
            return Some(text((
                "Already assigned to this action.",
                "此操作已使用该快捷键或前缀。",
            )));
        }
        None
    }

    pub(super) fn finish(
        &mut self,
        remove_conflicts: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(value) = self.value() else { return };
        if self.issue(cx).is_some() {
            return;
        }
        let conflicts = self.conflicts(cx);
        let _ = self.owner.update(cx, |panel, cx| {
            if let Some((i, replace)) = self.target {
                if remove_conflicts {
                    for (other, key) in conflicts {
                        let entry = &panel.catalog.entries[other];
                        let mut keys = entry.keys(&panel.changes).to_vec();
                        keys.retain(|s| *s != key);
                        entry.set(keys, &mut panel.changes);
                    }
                }
                let entry = &panel.catalog.entries[i];
                let mut keys = entry.keys(&panel.changes).to_vec();
                if let Some(n) = replace {
                    if let Some(key) = keys.get_mut(n) {
                        *key = value;
                    }
                } else {
                    keys.push(value);
                }
                entry.set(keys, &mut panel.changes);
                cx.notify();
            } else {
                panel.filter.update(cx, |f, cx| f.set_value("", w, cx));
                panel.by_key = Some(value);
                panel.filter_changed(cx);
            }
        });
        w.close_dialog(cx);
    }

    fn field(&self, second: bool, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let owner = cx.entity().downgrade();
        let value = if second { &self.second } else { &self.first };
        let selected = self.second_active == second && self.focus.is_focused(w);
        let show_double = !second
            && self
                .target
                .is_none_or(|(index, _)| self.catalog.entries[index].allows_gesture());
        h_flex()
            .id(if second {
                "keymap-second"
            } else {
                "keymap-first"
            })
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .pl_2()
            .rounded(px(4.))
            .bg(rgb(p.background))
            .border_1()
            .border_color(rgb(if selected { p.drop_border } else { p.border }))
            .when(selected, |v| v.border_2())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.second_active = second;
                    s.focus.focus(w, cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .when(value.is_none(), |v| v.text_color(rgb(p.muted)))
                    .child(
                        value.as_ref().map(|k| display(k)).unwrap_or_else(|| {
                            text(("Press a shortcut", "请按下快捷键")).to_owned()
                        }),
                    ),
            )
            .child(
                Button::new(if second {
                    "second-special-key"
                } else {
                    "first-special-key"
                })
                .small()
                .ghost()
                .label("+")
                .tooltip(text(("Set shortcut with special keys", "选择特殊按键")))
                .dropdown_menu(move |mut menu, _, _| {
                    for key in [
                        "escape",
                        "enter",
                        "tab",
                        "shift-tab",
                        "space",
                        "backspace",
                        "delete",
                        DOUBLE_SHIFT,
                    ] {
                        if key == DOUBLE_SHIFT && !show_double {
                            continue;
                        }
                        let owner = owner.clone();
                        menu = menu.item(PopupMenuItem::new(display(key)).on_click(
                            move |_, w, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    s.second_active = second;
                                    s.set(key.to_owned(), cx);
                                    s.focus.focus(w, cx);
                                });
                            },
                        ));
                    }
                    menu
                }),
            )
    }
}
impl Render for Recorder {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui_theme::palette(cx);
        let conflicts = self.conflicts(cx);
        let issue = self.issue(cx);
        let disabled = self.value().is_none() || issue.is_some();
        let same_scope = self.target.is_some_and(|(i, _)| {
            conflicts
                .iter()
                .any(|(j, _)| self.catalog.entries[i].scope == self.catalog.entries[*j].scope)
        });
        let clash = !conflicts.is_empty();
        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .track_focus(&self.focus)
            .capture_key_down(|_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .when_some(self.target, |v, (i, _)| {
                let entry = &self.catalog.entries[i];
                v.child(
                    h_flex()
                        .gap_2()
                        .child(text(entry.name))
                        .child(div().text_color(rgb(p.muted)).child(text(entry.group()))),
                )
            })
            .child(h_flex().w_full().child(self.field(false, w, cx)))
            .when(self.first.as_deref() != Some(DOUBLE_SHIFT), |v| {
                v.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Checkbox::new("keymap-chord")
                                .label(text(("Second stroke", "第二次按键")))
                                .checked(self.chord)
                                .on_click(cx.listener(|s, value, w, cx| {
                                    s.chord = *value;
                                    s.second_active = *value && s.first.is_some();
                                    s.second = None;
                                    s.focus.focus(w, cx);
                                    cx.notify();
                                })),
                        )
                        .when(self.chord, |v| v.child(self.field(true, w, cx))),
                )
            })
            .when_some(issue, |v, issue| {
                v.child(div().text_color(rgb(p.error)).child(issue))
            })
            .when(clash, |v| {
                v.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_color(rgb(p.warning))
                                .child(text(("Already assigned to", "已分配给以下操作"))),
                        )
                        .child(
                            v_flex()
                                .id("keymap-conflicts")
                                .max_h(px(112.))
                                .overflow_y_scroll()
                                .children(conflicts.iter().map(|(i, k)| {
                                    let entry = &self.catalog.entries[*i];
                                    div().flex_shrink_0().child(format!(
                                        "{}  ›  {}    {}",
                                        text(entry.group()),
                                        text(entry.name),
                                        display(k)
                                    ))
                                })),
                        ),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("keymap-confirm")
                            .primary()
                            .disabled(disabled)
                            .label(if clash {
                                text(("Remove and Assign", "移除冲突并分配"))
                            } else {
                                t("OK")
                            })
                            .on_click(cx.listener(move |s, _, w, cx| s.finish(clash, w, cx))),
                    )
                    .when(clash && !same_scope, |v| {
                        v.child(
                            Button::new("keymap-keep")
                                .label(text(("Keep Both", "保留两者")))
                                .disabled(disabled)
                                .on_click(cx.listener(|s, _, w, cx| s.finish(false, w, cx))),
                        )
                    })
                    .child(
                        Button::new("keymap-cancel")
                            .label(t("Cancel"))
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    ),
            )
    }
}
