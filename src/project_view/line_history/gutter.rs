use super::*;
use chrono::{DateTime, Local};
use gpui_kit::component::tooltip::Tooltip;

fn date(revision: &Revision) -> Option<DateTime<Local>> {
    DateTime::from_timestamp(revision.time, 0).map(|d| d.with_timezone(&Local))
}
fn day(revision: &Revision) -> String {
    let Some(dt) = date(revision) else {
        return String::new();
    };
    match (Local::now().date_naive() - dt.date_naive()).num_days() {
        0 => t("Today").into(),
        1 => t("Yesterday").into(),
        _ => dt.format("%y/%m/%d").to_string(),
    }
}

fn hint(rev: &Revision, window: &mut Window, cx: &mut App) -> AnyView {
    let when = date(rev)
        .map(|d| d.format("%Y/%m/%d %H:%M").to_string())
        .unwrap_or_default();
    let hash = rev.id.hash.clone();
    let author = format!("{}: {} {}", t("Author"), rev.author, rev.email);
    let date = format!("{}: {when}", t("Date"));
    let message = rev.summary.clone();
    Tooltip::element(move |_, cx| {
        v_flex()
            .max_w(px(530.))
            .p_2()
            .child(
                h_flex().child("commit ").child(
                    div()
                        .text_color(rgb(crate::ui_theme::color(cx, 0x6b9bfa, 0x2f65ca)))
                        .child(hash.clone()),
                ),
            )
            .child(author.clone())
            .child(date.clone())
            .child(div().mt_3().whitespace_normal().child(message.clone()))
    })
    .build(window, cx)
}

fn cell(
    owner: WeakEntity<FileTab>,
    row: usize,
    rev: Option<Arc<Revision>>,
    width: Pixels,
    height: Pixels,
    line: Pixels,
    popup_open: bool,
    cx: &App,
) -> AnyElement {
    let mut cell = div()
        .id(("annotation", row))
        .w(width)
        .h(height)
        .overflow_hidden();
    if let Some(commit) = rev.clone() {
        let shade = commit.shade;
        let bg = crate::ui_theme::color(
            cx,
            [0x304f8c, 0x304878, 0x304165, 0x2e3952, 0x2a3244][shade],
            [0xc4dcff, 0xcfe2ff, 0xdbe9ff, 0xe5efff, 0xeef5ff][shade],
        );
        let fg = if commit.latest {
            crate::ui_theme::color(cx, 0xdfebff, 0x152945)
        } else {
            crate::ui_theme::color(cx, 0xa5afbf, 0x50637b)
        };
        let tip = commit.clone();
        let jump = owner.clone();
        let date = day(&commit);
        let size = (line * 0.61).clamp(px(10.), px(18.));
        cell = cell
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .cursor_pointer()
            .child(
                h_flex()
                    .h(line)
                    .px(px(5.))
                    .text_size(size)
                    .line_height(line)
                    .child(
                        div()
                            .w(if plico::i18n::is_chinese() && date.chars().count() <= 2 {
                                width * 0.46
                            } else {
                                width * 0.61
                            })
                            .flex_shrink_0()
                            .truncate()
                            .child(date),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(commit.author.clone()),
                    ),
            )
            .when(!popup_open, |v| {
                v.tooltip(move |window, cx| hint(&tip, window, cx))
            })
            .on_click(move |_, _, cx| {
                let _ = jump.update(cx, |s, cx| {
                    if s.matches_annotation(row, &commit) {
                        cx.emit(ShowLineCommit(commit.id.clone()))
                    }
                });
            });
    }
    cell.context_menu(move |menu, _, cx| {
        // A stationary pointer must not raise a tooltip over its own menu.
        let focus = menu.focus_handle(cx);
        let _ = owner.update(cx, |s, cx| {
            if let Some(state) = &mut s.line_history {
                state.popup = Some(focus);
                cx.notify();
            }
        });
        let close = owner.clone();
        let diff = owner.clone();
        let source = rev.clone();
        let menu = menu
            .item(
                PopupMenuItem::new(t("Close Annotations")).on_click(move |_, w, cx| {
                    let _ = close.update(cx, |s, cx| {
                        if s.line_history.is_some() {
                            s.toggle_line_history(w, cx)
                        }
                    });
                }),
            )
            .item(
                PopupMenuItem::new(t("Show Diff"))
                    .icon(Icon::default().path("jb/diff_dark.svg").size(px(16.)))
                    .disabled(source.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(c) = &source {
                            let _ = diff.update(cx, |s, cx| {
                                if s.matches_annotation(row, c) {
                                    s.show_annotation_diff(row, c.clone(), cx)
                                }
                            });
                        }
                    }),
            );
        let Some(revision) = rev.clone() else {
            return menu;
        };
        let copy = owner.clone();
        let copied = revision.clone();
        let history = owner.clone();
        let local = owner
            .read_with(cx, |s, _| s.root == *revision.id.root)
            .unwrap_or(false);
        menu.item(
            PopupMenuItem::new(t("Copy Revision Number"))
                .icon(Icon::default().path("jb/copy_dark.svg").size(px(16.)))
                .on_click(move |_, _, cx| {
                    if copy
                        .read_with(cx, |s, _| s.matches_annotation(row, &copied))
                        .unwrap_or(false)
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.id.hash.clone()));
                    }
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t("Show in File History"))
                .disabled(!local)
                .on_click(move |_, _, cx| {
                    let _ = history.update(cx, |s, cx| {
                        if s.matches_annotation(row, &revision) {
                            cx.emit(HistoryRequested {
                                path: s.path.clone(),
                                revision: Some(revision.id.hash.clone()),
                                selection: None,
                            })
                        }
                    });
                }),
        )
    })
    .into_any_element()
}

impl FileTab {
    pub(super) fn matches_annotation(&self, row: usize, commit: &Arc<Revision>) -> bool {
        self.line_history
            .as_ref()
            .filter(|a| !a.mapping.cancelled() && !a.pending && !a.composing)
            .and_then(|a| a.rows.get(row))
            .and_then(Option::as_ref)
            .is_some_and(|c| Arc::ptr_eq(c, commit))
    }
    pub(in crate::project_view) fn annotation_width(&self, cx: &App) -> Pixels {
        self.line_history.as_ref().map_or(px(0.), |state| {
            crate::ui_font::editor_size(cx) * (state.width / 14.)
        })
    }
    pub(in crate::project_view) fn annotation_gutter(
        &self,
        viewer: &Entity<EditorState>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.line_history.as_ref()?;
        let owner = cx.entity().downgrade();
        let viewer = viewer.clone();
        let rows = state.rows.clone();
        let notice = state
            .error
            .clone()
            .or_else(|| state.snapshot.is_none().then(|| t("Loading…").into()));
        let active = state.mapping.clone();
        let pending = state.pending;
        let old = state.mapped_text.clone();
        let composing = state.composing;
        let popup = state.popup.clone();
        let cells = canvas(
            move |bounds, window, cx| {
                // The editor is prepainted first. Use its real logical line extents
                // in this frame, including folds, zoom and soft-wrap continuation.
                let popup_open = popup
                    .as_ref()
                    .is_some_and(|focus| focus.contains_focused(window, cx));
                let editor = viewer.read(cx);
                let extents = editor.visible_source_line_extents();
                let line = editor.line_height().unwrap_or(px(22.));
                let current = editor.text().clone();
                let caret = editor.cursor_position().line as usize;
                let mut elements = Vec::new();
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for (row, top, bottom) in extents {
                        if bottom <= bounds.top() || top >= bounds.bottom() {
                            continue;
                        }
                        let changed = pending
                            && !old.as_ref().is_some_and(|text| {
                                row < text.lines_len()
                                    && row < current.lines_len()
                                    && text.slice_line(row) == current.slice_line(row)
                            });
                        let rev = if active.cancelled() || changed || (composing && caret == row) {
                            None
                        } else {
                            rows.get(row).cloned().flatten()
                        };
                        let mut element = cell(
                            owner.clone(),
                            row,
                            rev,
                            width,
                            bottom - top,
                            line,
                            popup_open,
                            cx,
                        );
                        element.layout_as_root(
                            size(
                                AvailableSpace::Definite(width),
                                AvailableSpace::Definite(bottom - top),
                            ),
                            window,
                            cx,
                        );
                        element.prepaint_at(point(bounds.left(), top), window, cx);
                        elements.push(element);
                    }
                });
                elements
            },
            move |bounds, mut elements, window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for el in &mut elements {
                        el.paint(window, cx)
                    }
                });
            },
        )
        .size_full();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(width)
                .h_full()
                .overflow_hidden()
                .child(cells)
                .when_some(notice, |v, text| {
                    v.child(
                        div()
                            .id("annotation-notice")
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .p_1()
                            .text_xs()
                            .text_color(rgb(crate::ui_theme::palette(cx).muted))
                            .truncate()
                            .child(text.clone())
                            .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx)),
                    )
                })
                .into_any_element(),
        )
    }
}
