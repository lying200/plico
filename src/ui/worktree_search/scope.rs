use super::*;

pub(super) struct Editor {
    pub(super) input: Entity<InputState>,
    error: Option<String>,
    owner: WeakEntity<Panel>,
}

impl Panel {
    pub(super) fn scope_button(&self, cx: &Context<Self>) -> Button {
        let title = t("Project Exclusions");
        let label = match &self.project_exclusions {
            Err(_) => format!("{title} (!)…"),
            Ok(s) if s.is_empty() => format!("{title}…"),
            Ok(s) => format!(
                "{title} ({})…",
                s.split(',').filter(|s| !s.trim().is_empty()).count()
            ),
        };
        Button::new("project-search-scope")
            .ghost()
            .small()
            .label(label)
            .when(
                !matches!(&self.project_exclusions, Ok(s) if s.is_empty()),
                |b| b.selected(true),
            )
            .on_click(cx.listener(|s, _, w, cx| s.edit_scope(w, cx)))
    }

    pub(super) fn edit_scope(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.scope_editor.is_some() {
            return;
        }
        let owner = cx.entity().downgrade();
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(t("e.g. generated, *.map"))
                .default_value(self.project_exclusions.clone().unwrap_or_default())
        });
        let editor = cx.new(|_| Editor {
            input: input.clone(),
            error: self.project_exclusions.clone().err(),
            owner: owner.clone(),
        });
        self.scope_editor = Some(editor.clone());
        w.open_dialog(cx, move |dialog, _, _| {
            let confirm = editor.clone();
            let owner = owner.clone();
            dialog
                .centered(true)
                .w(px(510.))
                .title(t("Project Exclusions"))
                .overlay_closable(false)
                .child(editor.clone())
                .footer(crate::dialog_style::confirmation(
                    Button::new("save-project-exclusions")
                        .primary()
                        .label(t("OK")),
                ))
                .on_ok(move |_, _, cx| confirm.update(cx, |s, cx| s.save(cx)))
                .on_close(move |_, _, cx| {
                    let _ = owner.update(cx, |s, _| s.scope_editor = None);
                })
        });
        input.read(cx).focus_handle(cx).focus(w, cx);
    }
}

impl Editor {
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.input.read(cx).value();
        let Some(panel) = self.owner.upgrade() else {
            return true;
        };
        let root = &panel.read(cx).root;
        if let Err(error) = scanner::exclusions::save(root, &text) {
            self.error = Some(if error == scanner::INVALID_INPUT {
                t(scanner::INVALID_INPUT).into()
            } else {
                error
            });
            cx.notify();
            return false;
        }
        panel.update(cx, |s, cx| {
            s.scope_editor = None;
            s.project_exclusions = scanner::exclusions::load(&s.root);
            s.update_query(cx);
        });
        true
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui_theme::palette(cx);
        v_flex()
            .gap_2()
            .text_size(px(12.))
            .child(t(
                "Saved locally for Find in Files and double Shift in this project.",
            ))
            .child(div().mt_2().child(t("Excluded patterns")))
            .child(Input::new(&self.input).cleanable(true))
            .child(div().text_color(rgb(p.muted)).child(t(
                "Separate folders and globs with commas. Clear to remove project exclusions.",
            )))
            .when_some(self.error.clone(), |v, error| {
                v.child(
                    div()
                        .text_color(rgb(p.error))
                        .whitespace_normal()
                        .child(error),
                )
            })
            .capture_action(cx.listener(|s, _: &Enter, w, cx| {
                cx.stop_propagation();
                if s.save(cx) {
                    w.close_dialog(cx);
                }
            }))
    }
}
