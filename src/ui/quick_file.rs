//! Double Shift is a gesture, not a pending key chord. Never consume normal input.
use super::*;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Taps {
    down: Option<Instant>,
    last_up: Option<Instant>,
    focus: Option<WeakFocusHandle>,
    blocked: bool,
}

impl Taps {
    fn changed(&mut self, mods: Modifiers, now: Instant) -> bool {
        if mods.number_of_modifiers() > 0 {
            if !mods.shift || mods.number_of_modifiers() != 1 || self.down.is_some() || self.blocked
            {
                *self = Self {
                    blocked: true,
                    focus: self.focus.take(),
                    ..Self::default()
                };
                return false;
            }
            if self
                .last_up
                .is_some_and(|at| now.duration_since(at) > LIMIT)
            {
                self.last_up = None;
            }
            self.down = Some(now);
            return false;
        }
        if self
            .down
            .take()
            .is_none_or(|at| now.duration_since(at) > LIMIT)
        {
            *self = Self::default();
            return false;
        }
        if self.last_up.is_some() {
            *self = Self::default();
            return true;
        }
        self.last_up = Some(now);
        false
    }
}
impl Review {
    pub(super) fn observe_shift_interruptions(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Bound actions (e.g. Shift+Down) may finish before capture_key_down.
        let id = window.window_handle().window_id();
        cx.observe_keystrokes(move |s, e, w, _| {
            if w.window_handle().window_id() == id && e.keystroke.key != "shift" {
                s.shift_taps = Default::default();
            }
        })
        .detach();
        cx.observe_global_in::<crate::keymap::Active>(window, |s, _, _| {
            s.shift_taps = Default::default();
        })
        .detach();
        cx.on_focus_out(&self.focus, window, |s, _, _, _| {
            s.shift_taps = Default::default()
        })
        .detach();
    }

    pub(super) fn shift_changed(
        &mut self,
        e: &ModifiersChangedEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = w.focused(cx);
        if !crate::keymap::double_shift_enabled(cx)
            || focused.is_none()
            || self.welcome
            || self.settings_open
            || self.branch_popup.open
            || self.adjacent_menu.is_some()
            || self.paths_menu.read(cx).is_open()
            || self.user_menu.read(cx).is_open()
            || w.has_active_dialog(cx)
            || w.has_active_sheet(cx)
        {
            self.shift_taps = Default::default();
            return;
        }
        if self.shift_taps.focus.as_ref().and_then(|f| f.upgrade()) != focused {
            self.shift_taps = Default::default();
            self.shift_taps.focus = focused.map(|f| f.downgrade());
        }
        if self.shift_taps.changed(e.modifiers, Instant::now()) {
            self.open_search(true, w, cx);
        }
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    use super::{Duration, Instant, Modifiers, Taps};

    #[test]
    fn requires_two_short_uninterrupted_shift_releases() {
        let mut taps = Taps::default();
        let start = Instant::now();
        let mut send = |ms, shift, control| {
            taps.changed(
                Modifiers {
                    shift,
                    control,
                    ..Default::default()
                },
                start + Duration::from_millis(ms),
            )
        };
        for (ms, shift, control) in [
            (0, true, false),
            (450, false, false), // held
            (500, true, false),
            (510, false, false),
            (900, true, false),
            (915, false, false), // expired
            (920, true, false),
            (930, true, false),
            (940, false, false), // repeat
            (950, true, true),
            (960, true, false),
            (970, false, false), // control released first
            (980, true, false),
            (990, false, false),
            (1000, true, false),
        ] {
            assert!(!send(ms, shift, control), "{ms}");
        }
        assert!(send(1010, false, false));
        assert!(!send(1020, false, false));
    }
}
