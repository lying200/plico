//! Project actions capture the clicked entry, not an index into a refreshable list.
use super::*;
use gpui_kit::component::menu::PopupMenu;
use plico::project_files::operations::{Action as FileAction, Change, RECYCLE_SUPPORTED};

#[derive(Clone)]
pub(crate) struct Request {
    pub action: FileAction,
    pub source: Entry,
    pub directory: PathBuf,
    pub marker: Option<String>,
}
impl EventEmitter<Request> for ProjectView {}

pub(super) struct Clipboard {
    source: Entry,
    cut: bool,
    marker: String,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Copy,
    Cut,
    Paste,
    Edit(FileAction),
}

fn writable(entry: &Entry) -> bool {
    !entry.path.as_os_str().is_empty() && matches!(entry.kind, Kind::Directory | Kind::File)
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
fn folder(entry: &Entry) -> PathBuf {
    if entry.kind == Kind::Directory {
        entry.path.clone()
    } else {
        entry.path.parent().unwrap_or(Path::new("")).to_owned()
    }
}

impl ProjectView {
    pub(super) fn is_cut(&self, entry: &Entry) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|c| c.cut && c.source == *entry)
    }
    pub(super) fn entry(&self) -> Option<Entry> {
        self.rows
            .get(self.active)
            .filter(|(_, _, more)| !more)
            .map(|(e, _, _)| e.clone())
    }
    pub(super) fn keyboard(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry() {
            self.command(command, entry, cx);
        }
    }
    fn command(&mut self, command: Command, entry: Entry, cx: &mut Context<Self>) {
        self.cancel_preview();
        self.cancel_reveal();
        match command {
            Command::Copy | Command::Cut if writable(&entry) => {
                let mut random = [0u8; 16];
                if let Err(error) = getrandom::fill(&mut random) {
                    self.error = Some(Notice::Io(error.to_string()));
                    cx.notify();
                    return;
                }
                // The system clipboard only carries a nonce and display text.
                // File identity and cut intent stay in the originating tree.
                let marker = format!("plico-file-{:032x}", u128::from_le_bytes(random));
                cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(
                    crate::ui_style::project_path_text(&self.root.join(&entry.path)),
                    marker.clone(),
                ));
                self.clipboard = Some(Clipboard {
                    source: entry,
                    cut: matches!(command, Command::Cut),
                    marker,
                });
                cx.notify();
            }
            Command::Paste => {
                let Some(clipboard) = self.current_clipboard(cx) else {
                    self.clipboard = None;
                    cx.notify();
                    return;
                };
                cx.emit(Request {
                    action: if clipboard.cut {
                        FileAction::Move
                    } else {
                        FileAction::Copy
                    },
                    source: clipboard.source.clone(),
                    directory: folder(&entry),
                    marker: Some(clipboard.marker.clone()),
                });
            }
            Command::Edit(action) if action.creating() || writable(&entry) => {
                if action == FileAction::Delete && !RECYCLE_SUPPORTED {
                    return;
                }
                let directory = if action.creating() {
                    folder(&entry)
                } else {
                    entry.path.parent().unwrap_or(Path::new("")).to_owned()
                };
                let source = if action.creating() {
                    Entry {
                        path: directory.clone(),
                        kind: Kind::Directory,
                    }
                } else {
                    entry
                };
                cx.emit(Request {
                    action,
                    source,
                    directory,
                    marker: None,
                });
            }
            _ => {}
        }
    }
    fn current_clipboard(&self, cx: &App) -> Option<&Clipboard> {
        self.clipboard.as_ref().filter(|c| {
            cx.read_from_clipboard()
                .is_some_and(|item| item.metadata() == Some(&c.marker))
        })
    }
    pub(crate) fn matches_clipboard(&self, marker: &str, cx: &App) -> bool {
        self.current_clipboard(cx)
            .is_some_and(|c| c.marker == marker)
    }
    pub(super) fn new_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry() else { return };
        self.cancel_preview();
        let owner = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            new_items(menu.action_context(self.focus.clone()), &owner, &entry).select_first()
        });
        let subscription = cx.subscribe(&menu, |s, _, _: &DismissEvent, cx| {
            s.new_menu = None;
            cx.notify();
        });
        menu.read(cx).focus_handle(cx).focus(window, cx);
        self.new_menu = Some((menu, subscription));
        cx.notify();
    }

    /// Seed the next worktree refresh, superseding any in-flight read of the
    /// old location. Keep expanded descendants and page through the new item.
    pub(crate) fn prepare_refresh(&mut self, change: &Change) {
        self.cancel_preview();
        self.cancel_reveal();
        self.token.cancel();
        self.loading = None;
        if let Some(old) = &change.removed {
            if self
                .clipboard
                .as_ref()
                .is_some_and(|c| c.source.path.starts_with(&old.path))
            {
                self.clipboard = None;
            }
        }
        let mut expanded: project_files::ExpansionState = self
            .directories
            .iter()
            .map(|(p, children)| (p.clone(), children.last().cloned()))
            .collect();
        if let Some(old) = &change.removed {
            let moved = expanded
                .extract_if(.., |p, _| p.starts_with(&old.path))
                .collect::<Vec<_>>();
            if let Some(new) = &change.added {
                for (p, last) in moved {
                    let dest = new.path.join(p.strip_prefix(&old.path).unwrap());
                    let last = last.map(|e| Entry {
                        path: dest.join(e.path.file_name().unwrap_or_default()),
                        kind: e.kind,
                    });
                    expanded.insert(dest, last);
                }
            }
        }
        if let Some(target) = &change.added {
            let mut child = target.clone();
            while let Some(parent) = child.path.parent().map(Path::to_owned) {
                let last = expanded.entry(parent.clone()).or_default();
                if last
                    .as_ref()
                    .is_none_or(|l| project_files::compare_entries(l, &child).is_lt())
                {
                    *last = Some(child);
                }
                child = Entry {
                    path: parent,
                    kind: Kind::Directory,
                };
            }
            self.restore_selection = Some((target.path.clone(), false));
        }
        self.refresh_restore = Some(expanded);
    }
}

fn item(
    owner: &WeakEntity<ProjectView>,
    entry: &Entry,
    label: &'static str,
    command: Command,
) -> PopupMenuItem {
    let entry = entry.clone();
    let owner = owner.clone();
    PopupMenuItem::new(t(label)).on_click(move |_, _, cx| {
        let _ = owner.update(cx, |s, cx| s.command(command, entry.clone(), cx));
    })
}

pub(super) fn new_items(
    menu: PopupMenu,
    owner: &WeakEntity<ProjectView>,
    entry: &Entry,
) -> PopupMenu {
    menu.item(item(
        owner,
        entry,
        "File",
        Command::Edit(FileAction::NewFile),
    ))
    .item(
        item(
            owner,
            entry,
            "Directory",
            Command::Edit(FileAction::NewDirectory),
        )
        .icon(Icon::default().path("jb/folder_dark.svg")),
    )
}

pub(super) fn before_paths(
    menu: PopupMenu,
    owner: &WeakEntity<ProjectView>,
    entry: &Entry,
    w: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let new_owner = owner.clone();
    let target = entry.clone();
    menu.submenu(t("New"), w, cx, move |menu, _, _| {
        new_items(menu, &new_owner, &target)
    })
    .separator()
    .item(
        item(owner, entry, "Cut", Command::Cut)
            .action(Box::new(CutProjectItems))
            .disabled(!writable(entry)),
    )
    .item(
        item(owner, entry, "Copy", Command::Copy)
            .icon(Icon::default().path("jb/copy_dark.svg"))
            .action(Box::new(CopyProjectItems))
            .disabled(!writable(entry)),
    )
}

pub(super) fn after_paths(
    menu: PopupMenu,
    owner: &WeakEntity<ProjectView>,
    entry: &Entry,
    cx: &App,
) -> PopupMenu {
    let paste = owner
        .upgrade()
        .is_some_and(|view| view.read(cx).current_clipboard(cx).is_some());
    menu.item(
        item(owner, entry, "Paste", Command::Paste)
            .action(Box::new(PasteProjectItems))
            .disabled(!paste),
    )
    .when(writable(entry), |menu| {
        menu.separator()
            .item(
                item(owner, entry, "Rename…", Command::Edit(FileAction::Rename))
                    .action(Box::new(RenameProjectItem)),
            )
            .when(RECYCLE_SUPPORTED, |menu| {
                menu.separator().item(
                    item(owner, entry, "Delete…", Command::Edit(FileAction::Delete))
                        .action(Box::new(DeleteProjectItems)),
                )
            })
    })
    .separator()
}
