//! Coordinate the app's single settings editor without retaining closed projects.
use super::*;

#[derive(Clone)]
struct Owner {
    window: AnyWindowHandle,
    view: WeakEntity<Review>,
}

impl Global for Owner {}

fn label(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Plico".into())
}

impl Review {
    pub(super) fn claim_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let next = Owner {
            window: window.window_handle(),
            view: cx.entity().downgrade(),
        };
        if let Some(current) = cx.try_global::<Owner>().cloned()
            && current.window.window_id() != next.window.window_id()
            && let Some(previous) = current.view.upgrade()
            && previous.read(cx).settings_open
        {
            let path = self.repo.path.clone();
            let switch = current.window.update(cx, |_, w, cx| {
                previous.update(cx, |old, cx| {
                    // An unfinished capture belongs to the original window. Do
                    // not pop just the recorder and strand its settings below.
                    let pending = old.settings_draft.as_ref().is_some_and(|d| {
                        d.switching || d.keymap.as_ref().is_some_and(|p| p.read(cx).recording())
                    });
                    if pending || old.repo.path == path {
                        w.activate_window();
                        return false;
                    }
                    if old.settings_modified(cx) {
                        w.activate_window();
                        old.confirm_settings_switch(next.clone(), path, w, cx);
                        return false;
                    }
                    old.close_settings(cx);
                    w.close_dialog(cx);
                    true
                })
            });
            if !matches!(switch, Ok(true)) {
                return false;
            }
        }
        cx.set_global(next);
        true
    }

    fn confirm_settings_switch(
        &mut self,
        next: Owner,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &mut self.settings_draft else {
            return;
        };
        draft.switching = true;
        let source = label(&self.repo.path);
        let target = label(&path);
        let title = if i18n::is_chinese() {
            format!("“{source}”的设置有未保存的更改。要在切换到“{target}”之前应用这些更改吗？")
        } else {
            format!(
                "You have unsaved changes in the settings for “{source}”. Do you want to apply them before switching to “{target}”?"
            )
        };
        let owner = cx.entity().downgrade();
        let session = self.settings_session;
        window.open_dialog(cx, move |dialog, w, _| {
            let cancel = owner.clone();
            let finish = {
                let next = next.clone();
                let path = path.clone();
                let owner = owner.clone();
                move |save: bool, w: &mut Window, cx: &mut App| {
                    // Pop the prompt first. On validation failure keep the old
                    // settings open on the page with the error.
                    w.close_dialog(cx);
                    let _ = owner.update(cx, |old, cx| {
                        if old.settings_session != session || !old.settings_open {
                            return;
                        }
                        if let Some(d) = &mut old.settings_draft {
                            d.switching = false;
                        }
                        let Some(target) = next.view.upgrade() else {
                            return;
                        };
                        if target.read(cx).repo.path != path {
                            return;
                        }
                        if !next
                            .window
                            .update(cx, |_, dest, cx| !dest.has_active_dialog(cx))
                            .unwrap_or(false)
                        {
                            return;
                        }
                        if save {
                            old.apply_settings(true, w, cx);
                            if old.settings_open {
                                return;
                            }
                        } else {
                            old.close_settings(cx);
                        }
                        w.close_dialog(cx);
                        cx.remove_global::<Owner>();
                        let _ = next.window.update(cx, |_, dest, cx| {
                            dest.activate_window();
                            target.update(cx, |s, cx| s.open_settings(dest, cx));
                        });
                    });
                }
            };
            let discard = finish.clone();
            dialog
                .title(
                    h_flex()
                        .gap_3()
                        .child(gpui_kit::img("jb/warningDialog_dark_4x.svg").size(px(28.)))
                        .child(t("Unsaved Changes")),
                )
                .w(px(460.).min(w.viewport_size().width - px(24.)))
                .centered(true)
                .overlay_closable(false)
                .child(div().pl(px(40.)).whitespace_normal().child(title.clone()))
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogAction::new().child(
                                Button::new("settings-switch-apply")
                                    .primary()
                                    .label(t("Apply")),
                            ),
                        )
                        .child(
                            Button::new("settings-switch-discard")
                                .label(t("Don't Save"))
                                .on_click(move |_, w, cx| discard(false, w, cx)),
                        )
                        .child(
                            gpui_kit::component::dialog::DialogClose::new()
                                .trigger(|b| b.label(t("Cancel"))),
                        ),
                )
                .on_ok(move |_, w, cx| {
                    finish(true, w, cx);
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = cancel.update(cx, |s, _| {
                        if s.settings_session == session
                            && let Some(d) = &mut s.settings_draft
                        {
                            d.switching = false;
                        }
                    });
                })
        });
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    use gpui::component::Root;

    fn project(cx: &mut gpui::TestAppContext, name: &str) -> (Entity<Review>, AnyWindowHandle) {
        let mut project = None;
        cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            view.update(cx, |s, _| {
                s.repo = Repository::new(std::env::temp_dir().join(name))
            });
            project = Some((view.clone(), w.window_handle()));
            Root::new(view, w, cx)
        });
        project.unwrap()
    }

    #[gpui::test]
    fn changing_project_preserves_dirty_settings_until_cancel_or_discard(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let (a, first) = project(cx, "settings-first");
        let (b, second) = project(cx, "settings-second");
        first
            .update(cx, |_, w, cx| {
                a.update(cx, |s, cx| {
                    s.open_settings(w, cx);
                    s.settings_draft.as_mut().unwrap().file_preview = !s.file_preview;
                })
            })
            .unwrap();
        second
            .update(cx, |_, w, cx| b.update(cx, |s, cx| s.open_settings(w, cx)))
            .unwrap();
        cx.run_until_parked();
        first
            .update(cx, |_, w, cx| {
                assert!(a.read(cx).settings_draft.as_ref().unwrap().switching);
                assert!(!b.read(cx).settings_open);
                w.dispatch_action(Box::new(gpui::base::actions::Cancel), cx);
            })
            .unwrap();
        cx.run_until_parked();
        first
            .update(cx, |_, w, cx| {
                assert!(w.has_active_dialog(cx));
                let old = a.read(cx);
                assert!(!old.settings_draft.as_ref().unwrap().switching);
                assert!(old.settings_modified(cx));
                assert!(!b.read(cx).settings_open);
            })
            .unwrap();
    }

    #[gpui::test]
    fn preview_preference_is_shared_by_open_and_new_projects(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        cx.update(|cx| cx.set_global(FilePreview(false)));
        let (a, _) = project(cx, "settings-first");
        let (b, _) = project(cx, "settings-second");
        cx.update(|cx| cx.set_global(FilePreview(true)));
        cx.run_until_parked();
        let (c, _) = project(cx, "settings-third");
        for view in [&a, &b, &c] {
            assert!(view.read_with(cx, |s, _| s.file_preview));
        }
        cx.update(|cx| cx.set_global(FilePreview(false)));
        cx.run_until_parked();
        for view in [&a, &b, &c] {
            assert!(!view.read_with(cx, |s, _| s.file_preview));
        }
    }
}
