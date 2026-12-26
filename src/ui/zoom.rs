//! Window zoom is independent of stored font sizes and monitor DPI.
use super::*;
use layout_preferences::{ZOOM_STEPS, parse_zoom};

actions!(review, [ZoomIn, ZoomOut, ResetZoom]);

struct Zoom {
    percent: u16,
    error: Option<ZoomFailure>,
}

#[derive(Clone)]
struct ZoomFailure {
    requested: u16,
    message: String,
}
impl Global for Zoom {}

pub(super) fn percent(cx: &App) -> u16 {
    cx.try_global::<Zoom>().map_or(100, |zoom| zoom.percent)
}

fn change(value: u16, cx: &mut App) {
    let current = percent(cx);
    let error = if current == value {
        None
    } else {
        layout_preferences::save_zoom(value)
            .err()
            .map(|e| ZoomFailure {
                requested: value,
                message: format!("{}: {e}", t("Settings could not be saved")),
            })
    };
    cx.set_global(Zoom {
        percent: if error.is_some() { current } else { value },
        error,
    });
}

fn step(current: u16, increase: bool) -> u16 {
    if increase {
        ZOOM_STEPS.into_iter().find(|&p| p > current)
    } else {
        ZOOM_STEPS.into_iter().rev().find(|&p| p < current)
    }
    .unwrap_or(current)
}

pub(super) fn init(cx: &mut App) {
    // Win32 turns Shift+= into '+' and clears Shift before GPUI dispatch.
    // Resolve bindings through the same layout mapper as native key events.
    let binding = |key, action| {
        KeyBinding::load(
            key,
            action,
            None,
            false,
            None,
            cx.keyboard_mapper().as_ref(),
        )
        .expect("valid zoom shortcut")
    };
    cx.bind_keys([
        binding("alt-shift-=", Box::new(ZoomIn)),
        binding("alt-shift--", Box::new(ZoomOut)),
        binding("alt-shift-0", Box::new(ResetZoom)),
    ]);
    cx.on_action(|_: &ZoomIn, cx| change(step(percent(cx), true), cx));
    cx.on_action(|_: &ZoomOut, cx| change(step(percent(cx), false), cx));
    cx.on_action(|_: &ResetZoom, cx| change(100, cx));
}

impl Review {
    pub(super) fn confirm_zoom(&self, cx: &mut Context<Self>) -> bool {
        let Some(draft) = &self.settings_draft else {
            return true;
        };
        let Some(value) = parse_zoom(&draft.zoom_input.read(cx).value()) else {
            return false;
        };
        if value != percent(cx) {
            change(value, cx);
        }
        // A previous failed write must not veto an unchanged or reverted draft.
        value == percent(cx)
    }

    pub(super) fn init_zoom(window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<Zoom>() {
            cx.set_global(Zoom {
                percent: layout_preferences::load_zoom(),
                error: None,
            });
        }
        gpui_windows::set_ui_zoom(window, percent(cx), cx);
        cx.observe_global_in::<Zoom>(window, |s, window, cx| {
            let value = percent(cx);
            gpui_windows::set_ui_zoom(window, value, cx);
            let error = cx.global::<Zoom>().error.clone();
            if let Some(draft) = &s.settings_draft {
                // Keep the requested value for retry only in the open dialog.
                let value = error.map_or(value, |failure| failure.requested);
                draft.zoom_input.update(cx, |input, cx| {
                    input.set_value(format!("{value}%"), window, cx);
                });
            } else if let Some(failure) = error {
                s.error = Some(failure.message);
            }
            cx.notify();
        })
        .detach();
    }

    pub(super) fn zoom_input(window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input =
            cx.new(|cx| InputState::new(window, cx).default_value(format!("{}%", percent(cx))));
        cx.subscribe(&input, |s, input, event: &InputEvent, cx| {
            if s.settings_draft
                .as_ref()
                .is_none_or(|d| d.zoom_input != input)
            {
                return;
            }
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && let Some(value) = parse_zoom(&input.read(cx).value())
                && value != percent(cx)
            {
                change(value, cx);
            }
            cx.notify();
        })
        .detach();
        input
    }

    pub(super) fn zoom_control(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let current = percent(cx);
        let input = &self.settings_draft.as_ref().unwrap().zoom_input;
        let palette = crate::ui_theme::palette(cx);
        let requested = parse_zoom(&input.read(cx).value());
        let invalid = requested.is_none();
        let picker = h_flex()
            .w(px(90.))
            .h(px(28.))
            .flex_shrink_0()
            .border_1()
            .rounded(px(4.))
            .bg(cx.theme().background)
            .border_color(rgb(if invalid {
                palette.error
            } else {
                palette.popup_border
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).small().appearance(false)),
            )
            .child(
                div()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(palette.popup_border))
                    .child(
                        Button::new("settings-zoom")
                            .ghost()
                            .size(px(26.))
                            .icon(jb_icon("chevronDown_dark.svg").size(px(14.)))
                            .accessibility_label(t("Zoom:"))
                            .dropdown_menu(move |mut menu, window, _| {
                                menu = menu.scrollable(true).max_h(
                                    (window.viewport_size().height - px(50.))
                                        .min(px(300.))
                                        .max(px(54.)),
                                );
                                for value in ZOOM_STEPS {
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("{value}%"))
                                            .checked(current == value)
                                            .on_click(move |_, _, cx| change(value, cx)),
                                    );
                                }
                                menu
                            }),
                    ),
            );
        let error = if invalid {
            Some(t("Enter a whole number from 50 to 400.").to_owned())
        } else {
            cx.global::<Zoom>()
                .error
                .as_ref()
                .filter(|failure| Some(failure.requested) == requested)
                .map(|failure| failure.message.clone())
        };
        v_flex()
            .gap_1()
            .pl(if compact { px(0.) } else { px(24.) })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(t("Zoom:"))
                    .child(picker)
                    .when(!compact, |row| {
                        row.child(
                            div()
                                .text_color(rgb(palette.muted))
                                .text_size(px(12.))
                                .child(t(
                                    "Alt+Shift+= / Alt+Shift+− to zoom, Alt+Shift+0 to reset.",
                                )),
                        )
                    })
                    .when(current != 100 || requested != Some(100), |row| {
                        row.child(
                            Button::new("zoom-reset")
                                .ghost()
                                .p_0()
                                .h(px(24.))
                                .text_color(rgb(crate::ui_theme::color(cx, 0x589df6, 0x2f5eb9)))
                                .label(t("Reset to default"))
                                .on_click(|_, _, cx| change(100, cx)),
                        )
                    }),
            )
            .when_some(error, |row, error| {
                row.child(div().text_color(rgb(palette.error)).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{ZOOM_STEPS, step};
    #[test]
    fn zoom_steps_stop_at_limits_and_bracket_custom_values() {
        assert_eq!(step(70, false), 70);
        assert_eq!(step(200, true), 200);
        assert_eq!(step(120, true), 125);
        assert_eq!(step(120, false), 110);
        for pair in ZOOM_STEPS.windows(2) {
            assert_eq!(step(pair[0], true), pair[1]);
            assert_eq!(step(pair[1], false), pair[0]);
        }
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod window_tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    use gpui::component::Root;

    #[gpui::test]
    fn failed_zoom_is_retryable_and_does_not_block_reopened_settings(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut view = None;
        let (_, window) = cx.add_window_view(|w, cx| {
            let review = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            view = Some(review.clone());
            Root::new(review, w, cx)
        });
        let view = view.unwrap();
        window.update(|w, cx| view.update(cx, |s, cx| s.open_settings(w, cx)));
        window.update(|_, cx| {
            cx.set_global(Zoom {
                percent: 100,
                error: Some(ZoomFailure {
                    requested: 110,
                    message: "write failed".into(),
                }),
            })
        });
        window.update(|w, cx| {
            view.update(cx, |s, cx| {
                let draft = s.settings_draft.as_ref().unwrap();
                assert_eq!(percent(cx), 100);
                assert_eq!(draft.zoom_input.read(cx).value().as_ref(), "110%");
                s.close_settings(cx);
                w.close_dialog(cx);
                s.open_settings(w, cx);
                let draft = s.settings_draft.as_ref().unwrap();
                assert_eq!(draft.zoom_input.read(cx).value().as_ref(), "100%");
                assert!(s.confirm_zoom(cx));
            });
        });
    }

    #[gpui::test]
    fn open_settings_follow_applied_zoom_across_windows_and_cancel(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        cx.update(|cx| {
            cx.set_global(Zoom {
                percent: 100,
                error: None,
            })
        });
        let mut first = None;
        let (_, window) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            first = Some(view.clone());
            Root::new(view, w, cx)
        });
        let first = first.unwrap();
        window.update(|w, cx| first.update(cx, |s, cx| s.open_settings(w, cx)));
        let fonts = cx.update(|cx| crate::ui_font::Preferences::current(cx));
        cx.update(|cx| {
            cx.set_global(Zoom {
                percent: 125,
                error: None,
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let draft = first.read(cx).settings_draft.as_ref().unwrap();
            assert_eq!(draft.zoom_input.read(cx).value().as_ref(), "125%");
        });
        let mut second = None;
        let (_, window) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            second = Some(view.clone());
            Root::new(view, w, cx)
        });
        window.update(|w, cx| {
            let second = second.unwrap();
            second.update(cx, |s, cx| {
                s.repo = Repository::new(std::env::temp_dir());
                s.open_settings(w, cx);
                let draft = s.settings_draft.as_ref().unwrap();
                assert_eq!(draft.zoom_input.read(cx).value().as_ref(), "125%");
                s.close_settings(cx);
                w.close_dialog(cx);
            });
            assert!(!first.read(cx).settings_open);
            assert_eq!(percent(cx), 125);
            assert_eq!(crate::ui_font::Preferences::current(cx), fonts);
        });
    }
}
