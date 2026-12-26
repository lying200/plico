//! File/directory prompts follow the Rebased Project popup and F5/F6 dialogs.
use super::*;
use gpui_kit::component::checkbox::Checkbox;

struct Form {
    name: Option<Entity<InputState>>,
    directory: Option<Entity<InputState>>,
    description: String,
    show_open: bool,
    open: bool,
    error: Option<String>,
}

fn description(request: &FileRequest, root: &Path) -> String {
    let file = request.source.kind == ItemKind::File;
    let path = &request.source.path;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let pattern = match (request.action, file) {
        (FileAction::Delete, true) => t("Delete file \"{}\"?"),
        (FileAction::Delete, false) => t("Delete directory \"{}\" and its contents?"),
        (FileAction::Rename, true) => t("Rename file '{}' to:"),
        (FileAction::Rename, false) => t("Rename directory '{}' to:"),
        (FileAction::Copy, true) => t("Copy file {}"),
        (FileAction::Copy, false) => t("Copy directory {}"),
        (FileAction::Move, true) => t("Move file {}"),
        (FileAction::Move, false) => t("Move directory {}"),
        _ => return String::new(),
    };
    if request.action.transferring() {
        pattern.replace("{}", &project_path_text(&root.join(path)))
    } else {
        pattern.replace("{}", &name)
    }
}

fn field(
    value: String,
    selection: std::ops::Range<usize>,
    w: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(w, cx).default_value(value));
    input.update(cx, |input, cx| input.set_selected_range(selection, cx));
    input
}

impl Form {
    fn new(request: &FileRequest, root: &Path, w: &mut Window, cx: &mut App) -> Self {
        let action = request.action;
        let file = request.source.kind == ItemKind::File;
        let name = (!matches!(action, FileAction::Delete | FileAction::Move)).then(|| {
            let initial = if action.creating() {
                String::new()
            } else {
                request
                    .source
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let end = if file {
                initial
                    .rfind('.')
                    .filter(|i| *i > 0)
                    .unwrap_or(initial.len())
            } else {
                initial.len()
            };
            field(initial, 0..end, w, cx)
        });
        let directory = action.transferring().then(|| {
            let initial = if request.directory.as_os_str().is_empty() {
                project_path_text(root)
            } else {
                project_path_text(&root.join(&request.directory))
            };
            let end = initial.len();
            let start = initial.rfind(['/', '\\']).map_or(0, |i| i + 1);
            field(initial, start..end, w, cx)
        });
        Self {
            name,
            directory,
            description: description(request, root),
            show_open: action.transferring() && file,
            open: matches!(action, FileAction::NewFile | FileAction::Copy),
            error: None,
        }
    }

    fn browse(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("Choose a directory").into()),
        });
        cx.spawn_in(w, async move |this, wx| {
            if let Some(dir) = result
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|p| p.into_iter().next())
            {
                let _ = this.update_in(wx, |s, w, cx| {
                    if let Some(directory) = &s.directory {
                        directory.update(cx, |field, cx| {
                            field.set_value(project_path_text(&dir), w, cx)
                        });
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn submit(&self, root: &Path, cx: &App) -> Result<Submission, &'static str> {
        let name = self
            .name
            .as_ref()
            .map(|field| field.read(cx).value().to_string());
        if name.as_ref().is_some_and(|n| n.trim().is_empty()) {
            return Err("Invalid file or directory name");
        }
        let mut directory = PathBuf::new();
        if let Some(field) = &self.directory {
            let value = field.read(cx).value();
            if value.is_empty() {
                return Err("Choose a directory");
            }
            let input = Path::new(value.as_ref());
            directory = if input.is_absolute() {
                let base = PathBuf::from(project_path_text(root));
                if !Path::new(&project_identity(input))
                    .starts_with(Path::new(&project_identity(&base)))
                {
                    return Err("Choose a location in the project without links or Git metadata.");
                }
                input.components().skip(base.components().count()).collect()
            } else {
                input.to_owned()
            };
        }
        Ok(Submission {
            name: name.unwrap_or_default(),
            directory,
            open: self.open,
        })
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .w_full()
            .min_w_0()
            .when(!self.description.is_empty(), |v| {
                v.child(
                    div()
                        .whitespace_normal()
                        .when(self.directory.is_some(), |d| {
                            d.font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(self.description.clone()),
                )
            })
            .when_some(self.name.as_ref(), |v, name| {
                v.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .when(self.directory.is_some(), |v| {
                            v.child(div().w(px(92.)).flex_shrink_0().child(t("New name:")))
                        })
                        .child(div().flex_1().min_w_0().child(Input::new(name).w_full())),
                )
            })
            .when_some(self.directory.as_ref(), |v, directory| {
                v.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(92.)).flex_shrink_0().child(t("To directory:")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(directory).w_full()),
                        )
                        .child(
                            Button::new("project-choose-directory")
                                .label("…")
                                .tooltip(t("Choose a directory"))
                                .on_click(cx.listener(|s, _, w, cx| s.browse(w, cx))),
                        ),
                )
            })
            .when(self.show_open, |v| {
                v.child(
                    Checkbox::new("project-open-editor")
                        .label(t("Open in Editor"))
                        .checked(self.open)
                        .on_click(cx.listener(|s, open, _, cx| {
                            s.open = *open;
                            cx.notify();
                        })),
                )
            })
            .when_some(self.error.clone(), |v, error| {
                v.child(
                    div()
                        .whitespace_normal()
                        .text_color(rgb(crate::ui_theme::color(cx, 0xf2a6a6, 0xc54e58)))
                        .child(error),
                )
            })
    }
}

impl Review {
    pub(super) fn project_file_dialog(
        &self,
        view: Entity<ProjectView>,
        request: FileRequest,
        prepared: Prepared,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = std::path::absolute(&self.repo.path).unwrap_or_else(|_| self.repo.path.clone());
        let owner = cx.entity().downgrade();
        let title = match request.action {
            FileAction::NewFile => "New File",
            FileAction::NewDirectory => "New Directory",
            FileAction::Rename => "Rename",
            FileAction::Move => "Move",
            FileAction::Copy => "Copy",
            FileAction::Delete => "Delete",
        };
        let label = if matches!(request.action, FileAction::Move | FileAction::Rename) {
            "Apply"
        } else {
            "OK"
        };
        let width = if request.action.transferring() {
            610.
        } else {
            390.
        };
        let form = cx.new(|cx| Form::new(&request, &root, w, cx));
        let fields = form.read(cx);
        let focus = fields
            .name
            .as_ref()
            .or(fields.directory.as_ref())
            .map(|input| input.read(cx).focus_handle(cx));
        w.open_dialog(cx, move |dialog, _, _| {
            let (owner, view, request, form, root, prepared) = (
                owner.clone(),
                view.clone(),
                request.clone(),
                form.clone(),
                root.clone(),
                prepared.clone(),
            );
            dialog
                .title(t(title))
                .w(px(width))
                .centered(true)
                .overlay_closable(false)
                .child(form.clone())
                .footer(crate::dialog_style::confirmation(
                    Button::new("project-file-confirm")
                        .primary()
                        .label(t(label)),
                ))
                .on_ok(move |_, w, cx| {
                    let input = match form.read(cx).submit(&root, cx) {
                        Ok(input) => input,
                        Err(error) => {
                            form.update(cx, |s, cx| {
                                s.error = Some(t(error).into());
                                cx.notify();
                            });
                            return false;
                        }
                    };
                    let view = view.clone();
                    let request = request.clone();
                    let prepared = prepared.clone();
                    let _ = owner.update(cx, |s, cx| {
                        if s.project_view.as_ref() == Some(&view) {
                            s.with_saved_documents(w, cx, move |s, w, cx| {
                                s.execute_project_file(view, request, prepared, input, w, cx)
                            });
                        }
                    });
                    true
                })
        });
        if let Some(focus) = focus {
            focus.focus(w, cx);
        }
    }
}
