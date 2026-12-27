//! Application-wide shortcuts. The shared map only owns definitions and user
//! overrides. Windows keep their own focus, gestures and command handlers.
//! Rebased ce76b45 KeymapImpl, KeymapScheme, KeyboardShortcutPanel (Apache 2.0).
mod catalog;
mod components;
#[cfg(all(test, feature = "desktop-tests"))]
mod line_tests;
mod local;
mod storage;
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;

use gpui::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, KeybindingKeystroke, Keystroke,
};
use gpui_kit as gpui;
pub(crate) use local::{GitCommand, LocalKey};
use std::{collections::BTreeMap, rc::Rc};
pub(crate) const DOUBLE_SHIFT: &str = "double-shift";
pub(crate) type Label = (&'static str, &'static str);
pub(crate) fn text((en, zh): Label) -> &'static str {
    if plico::i18n::is_chinese() { zh } else { en }
}

/// Missing entries inherit their defaults, empty entries are explicitly unbound.
pub(crate) type Overrides = BTreeMap<String, Vec<String>>;

pub(crate) struct Entry {
    pub id: String,
    pub scope: String,
    pub name: Label,
    pub defaults: Vec<String>,
    action: Box<dyn Action>,
    predicate: Option<Rc<KeyBindingContextPredicate>>,
}

impl Entry {
    pub fn keys<'a>(&'a self, changes: &'a Overrides) -> &'a [String] {
        changes.get(&self.id).unwrap_or(&self.defaults)
    }
    pub fn set(&self, keys: Vec<String>, changes: &mut Overrides) {
        if keys == self.defaults {
            changes.remove(&self.id);
        } else {
            changes.insert(self.id.clone(), keys);
        }
    }
    pub fn group(&self) -> Label {
        if self.action.as_any().is::<GitCommand>() {
            ("Git", "Git")
        } else {
            components::group(&self.scope)
        }
    }
    pub fn allows_gesture(&self) -> bool {
        self.action
            .as_any()
            .is::<crate::ui_actions::SearchEverywhere>()
    }
    pub fn blocks_text_input(&self, key: &str) -> bool {
        let Some(k) = key
            .split(' ')
            .next()
            .and_then(|part| Keystroke::parse(part).ok())
        else {
            return false;
        };
        !self.defaults.iter().any(|default| default == key)
            && !k.modifiers.control
            && !k.modifiers.alt
            && !k.modifiers.platform
            && (k.key.chars().count() == 1 || k.key == "space")
            && components::overlap(&self.scope, "Input")
    }

    fn eligible_with(&self, other: &Self) -> bool {
        // The same exclusion predicates used by GPUI must also be applied in
        // the conflict list. Ctrl+D in Local Changes does not shadow the Log.
        let mut contexts = [gpui::KeyContext::default(), gpui::KeyContext::default()];
        contexts[0].add(self.scope.clone());
        contexts[1].add(other.scope.clone());
        [self, other].iter().all(|entry| {
            entry
                .predicate
                .as_ref()
                .is_none_or(|p| p.depth_of(&contexts).is_some())
        })
    }

    fn binding(&self, key: &str, cx: &App) -> Result<KeyBinding, String> {
        // In particular Shift+= is delivered as + on Windows. Use the same
        // mapper for defaults, newly captured keys and restored preferences.
        KeyBinding::load(
            key,
            self.action.boxed_clone(),
            self.predicate.clone(),
            false,
            None,
            cx.keyboard_mapper().as_ref(),
        )
        .map_err(|e| e.to_string())
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub entries: Vec<Entry>,
    preserved: Vec<KeyBinding>,
}

impl Catalog {
    fn add(&mut self, scope: &'static str, name: Label, action: Box<dyn Action>, keys: &[&str]) {
        let mut id = action.name().to_owned();
        if let Some(git) = action.as_any().downcast_ref::<GitCommand>() {
            id = format!("Git.{git:?}");
        } else if let Some(key) = action.as_any().downcast_ref::<LocalKey>() {
            id = key.id.to_owned();
        }
        // A more specific panel continues to own its commands after rebinding.
        // In particular clearing LocalChanges.ShowDiff cannot unexpectedly
        // expose the Log's Ctrl+D while the user is in the Commit sidebar.
        let predicate = match scope {
            "Review" if action.as_any().is::<crate::ui_actions::Expand>() => {
                "Review && !CodeEditor && !LocalChanges && !VersionCompare && !StashFiles && !BranchCompareFiles"
            }
            "Review" if action.as_any().is::<crate::ui_actions::Refresh>() => {
                "Review && !LocalChanges"
            }
            "Review" if action.as_any().is::<crate::ui_actions::ShowMainMenu>() => {
                "Review && !PopupMenu && !Popover"
            }
            "Review" if action.as_any().is::<crate::ui_actions::Find>() => {
                "Review && !Input || BranchPopup"
            }
            "RebasePlan" => "RebasePlan && !Input",
            "UserFilterEditor" => "UserFilterEditor > Input || UserFilterEditor || UserFilterMenu",
            "PathsFilterEditor" => {
                "PathsFilterEditor > Input || PathsFilterEditor || PathsFilterMenu"
            }
            "SearchPanel" => "SearchPanel > Input || SearchPanel",
            "RebaseMessage" => "RebaseMessage > Input || RebaseMessage",
            "CommitEditor" => "CommitEditor > Input || CommitEditor",
            "AuthFields" => "AuthFields > Input || AuthFields",
            _ => scope,
        };
        let predicate = (!predicate.is_empty()).then(|| {
            Rc::new(
                KeyBindingContextPredicate::parse(predicate).expect("valid built-in key context"),
            )
        });
        self.entries.push(Entry {
            id: format!("{scope}/{id}"),
            scope: scope.to_owned(),
            name,
            defaults: keys.iter().map(|s| (*s).to_owned()).collect(),
            action,
            predicate,
        });
    }
    fn bindings(&self, changes: &Overrides, cx: &App) -> Result<Vec<KeyBinding>, String> {
        let mut bindings = self.preserved.clone();
        for entry in &self.entries {
            for key in entry.keys(changes) {
                if key == DOUBLE_SHIFT && entry.allows_gesture() {
                    continue;
                }
                if !valid_shortcut(key) || entry.blocks_text_input(key) {
                    return Err(format!("{} · {}", text(entry.name), key));
                }
                bindings.push(entry.binding(key, cx)?);
            }
        }
        Ok(bindings)
    }

    /// Conflicts refer to individual bindings, so reassigning one leaves the
    /// other keys and commands in unrelated focus scopes alone.
    pub fn conflicts(
        &self,
        index: usize,
        key: &str,
        changes: &Overrides,
        cx: &App,
    ) -> Vec<(usize, String)> {
        let target = &self.entries[index];
        let mut conflicts = Vec::new();
        for (i, other) in self.entries.iter().enumerate() {
            if i == index || !components::overlap(&target.scope, &other.scope) {
                continue;
            }
            for existing in other.keys(changes) {
                if collides(key, existing, cx) && target.eligible_with(other) {
                    conflicts.push((i, existing.clone()));
                }
            }
        }
        conflicts
    }
}

pub(crate) fn collides(a: &str, b: &str, cx: &App) -> bool {
    if a == DOUBLE_SHIFT || b == DOUBLE_SHIFT {
        return a == b;
    }
    let normalize = |s| {
        Keystroke::parse(s).ok().map(|k| {
            KeybindingKeystroke::new_with_mapper(k, false, cx.keyboard_mapper().as_ref())
                .inner()
                .unparse()
        })
    };
    // A one-stroke command and the first stroke of a chord are ambiguous.
    a.split_whitespace()
        .zip(b.split_whitespace())
        .all(|(a, b)| a == b || normalize(a) == normalize(b))
}

pub(crate) fn valid_shortcut(key: &str) -> bool {
    if key.is_empty() || key.len() > 96 || key.trim() != key || key.split(' ').count() > 2 {
        return false;
    }
    key.split(' ').all(|part| {
        let Ok(k) = Keystroke::parse(part) else {
            return false;
        };
        let s = k.key.as_str();
        if s.is_empty() || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return false;
        }
        s.chars().count() == 1
            || matches!(
                s,
                "backspace"
                    | "delete"
                    | "insert"
                    | "tab"
                    | "space"
                    | "enter"
                    | "escape"
                    | "home"
                    | "end"
                    | "left"
                    | "right"
                    | "up"
                    | "down"
                    | "pageup"
                    | "pagedown"
                    | "pause"
                    | "printscreen"
                    | "menu"
                    | "back"
                    | "forward"
                    | "clear"
                    | "help"
            )
            || s.strip_prefix('f')
                .and_then(|n| n.parse::<u8>().ok())
                .is_some_and(|n| (1..=24).contains(&n))
            || s.strip_prefix("numpad").is_some_and(|key| key.len() == 1)
    })
}

pub(crate) struct Active {
    pub catalog: Rc<Catalog>,
    pub changes: Overrides,
    pub warning: Option<String>,
}
impl Global for Active {}

/// Also used by independently constructed views in the desktop test harness.
/// This must never append defaults a second time as other projects open.
pub(crate) fn init(cx: &mut App) {
    if cx.has_global::<Active>() {
        return;
    }
    let catalog = Rc::new(catalog::build(cx));
    let (changes, warning) = match storage::load(&catalog) {
        Ok(changes) => (changes, None),
        Err(error) => (Overrides::new(), Some(error.to_string())),
    };
    let active = Active {
        catalog,
        changes,
        warning,
    };
    let bindings = active
        .catalog
        .bindings(&active.changes, cx)
        .expect("validated keymap");
    publish(active, bindings, cx);
    cx.on_keyboard_layout_change(|cx| {
        let active = cx.global::<Active>();
        if let Ok(bindings) = active.catalog.bindings(&active.changes, cx) {
            cx.clear_key_bindings();
            cx.bind_keys(bindings);
        }
    })
    .detach();
}

fn publish(active: Active, bindings: Vec<KeyBinding>, cx: &mut App) {
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
    cx.set_global(active);
    cx.refresh_windows();
}

pub(crate) fn apply(changes: Overrides, cx: &mut App) -> Result<(), String> {
    apply_with(changes, storage::save, cx)
}

fn apply_with(
    changes: Overrides,
    save: impl FnOnce(&Overrides) -> std::io::Result<()>,
    cx: &mut App,
) -> Result<(), String> {
    let catalog = cx.global::<Active>().catalog.clone();
    let bindings = catalog.bindings(&changes, cx)?;
    save(&changes).map_err(|e| e.to_string())?;
    publish(
        Active {
            catalog,
            changes,
            warning: None,
        },
        bindings,
        cx,
    );
    Ok(())
}

pub(crate) fn display(shortcut: &str) -> String {
    if shortcut == DOUBLE_SHIFT {
        return text(("Double Shift", "双 Shift")).to_owned();
    }
    shortcut
        .split_whitespace()
        .filter_map(|part| {
            let k = Keystroke::parse(part).ok()?;
            let mut keys = Vec::new();
            if k.modifiers.control {
                keys.push("Ctrl");
            }
            if k.modifiers.alt {
                keys.push("Alt");
            }
            if k.modifiers.platform {
                keys.push("Win");
            }
            if k.modifiers.shift {
                keys.push("Shift");
            }
            let key = match k.key.as_str() {
                "escape" => "Esc".to_string(),
                "pageup" => "Page Up".to_string(),
                "pagedown" => "Page Down".to_string(),
                s if (s.starts_with('f') && s[1..].parse::<u8>().is_ok())
                    || s.chars().count() == 1 =>
                {
                    s.to_uppercase()
                }
                s => {
                    let mut s = s.to_string();
                    if let Some(first) = s.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    s
                }
            };
            keys.push(&key);
            Some(keys.join("+"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn shortcut(scope: &str, action: &dyn Action, cx: &App) -> String {
    let Some(active) = cx.try_global::<Active>() else {
        return String::new();
    };
    active
        .catalog
        .entries
        .iter()
        .find(|e| e.scope == scope && e.action.partial_eq(action))
        .and_then(|e| e.keys(&active.changes).last())
        .map(|s| display(s))
        .unwrap_or_default()
}

pub(crate) fn hint(label: &str, scope: &str, action: &dyn Action, cx: &App) -> String {
    let key = shortcut(scope, action, cx);
    if key.is_empty() {
        label.to_owned()
    } else {
        format!("{label} · {key}")
    }
}

pub(crate) fn local_hint(label: &str, scope: &str, command: &str, cx: &App) -> String {
    let Some(active) = cx.try_global::<Active>() else {
        return label.to_owned();
    };
    let Some(key) = active
        .catalog
        .entries
        .iter()
        .find(|e| {
            e.scope == scope
                && e.action
                    .as_any()
                    .downcast_ref::<LocalKey>()
                    .is_some_and(|k| k.id == command)
        })
        .and_then(|e| e.keys(&active.changes).last())
    else {
        return label.to_owned();
    };
    if label.is_empty() {
        display(key)
    } else {
        format!("{label} · {}", display(key))
    }
}

pub(crate) fn double_shift_enabled(cx: &App) -> bool {
    let Some(active) = cx.try_global::<Active>() else {
        return true;
    };
    active
        .catalog
        .entries
        .iter()
        .find(|e| e.allows_gesture())
        .is_some_and(|e| e.keys(&active.changes).iter().any(|k| k == DOUBLE_SHIFT))
}
