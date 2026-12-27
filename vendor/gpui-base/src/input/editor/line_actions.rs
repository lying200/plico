//! Code-editor line commands. Work only on the affected rows and go through
//! the normal edit guard, including for a selection in a unified Diff.
use super::{EditorState, RopeExt, cursor::CursorSelection};
use gpui::{Context, Window, actions};
use std::ops::Range;

actions!(
    input,
    [Duplicate, MoveLineUp, MoveLineDown, ToggleLineComment]
);

impl EditorState {
    fn apply_line_edits(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        mut after: Vec<CursorSelection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() || !self.is_editable() || self.ime_marked_range.is_some() {
            return;
        }
        let before = self.selections.iter().copied().collect();
        self.undo_manager.begin_transaction();
        if self.replace_text_in_ranges(&edits, window, cx) {
            for sel in &mut after {
                sel.column_anchor = None;
            }
            self.selections.replace_all(after);
            self.selections.merge_overlapping();
            self.cursor_line_end_affinity = false;
            self.update_preferred_column();
            self.undo_manager
                .record_selections(before, self.selections.iter().copied().collect());
            self.scroll_to(self.cursor(), None, cx);
            cx.notify();
        }
        self.undo_manager.commit_transaction();
    }

    pub(super) fn duplicate(&mut self, _: &Duplicate, window: &mut Window, cx: &mut Context<Self>) {
        let mut after: Vec<_> = self.selections.iter().copied().collect();
        let mut order: Vec<_> = after.iter_mut().collect();
        order.sort_by_key(|s| s.start);
        // An explicit selection owns the rows it touches. A second, collapsed
        // cursor on one of them must not insert another copy inside that edit.
        let selected: Vec<_> = order
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| self.selected_rows(s.start..s.end))
            .collect();
        let mut edits = Vec::new();
        let mut shift = 0;
        let mut last_row = None;
        for sel in order {
            if sel.is_empty() {
                let row = self.text.offset_to_point(sel.start).row;
                let i = selected.partition_point(|r| *r.end() < row);
                if last_row != Some(row) && !selected.get(i).is_some_and(|r| r.contains(&row)) {
                    let end = self.text.line_end_offset(row);
                    let copy = format!("\n{}", self.text.slice_line(row));
                    shift += copy.len();
                    edits.push((end..end, copy));
                    last_row = Some(row);
                }
                sel.place_at(sel.start + shift, None);
            } else {
                // Include the original selection in the guarded range: a span
                // crossing a deleted line must not be copied onto a writable row.
                let range = sel.start..sel.end;
                let text = self.text.slice(range.clone()).to_string();
                edits.push((range, text.repeat(2)));
                sel.start = sel.end + shift;
                shift += text.len();
                sel.end += shift;
                sel.reversed = false;
            }
        }
        self.apply_line_edits(edits, after, window, cx);
    }

    // Adjacent selected lines move as a block even with several cursors.
    fn row_blocks(&self) -> Vec<Range<usize>> {
        let mut rows: Vec<_> = self
            .selections
            .iter()
            .map(|sel| {
                let rows = self.selected_rows(sel.start..sel.end);
                *rows.start()..*rows.end() + 1
            })
            .collect();
        rows.sort_by_key(|r| r.start);
        let mut blocks: Vec<Range<usize>> = Vec::new();
        for rows in rows {
            if let Some(last) = blocks.last_mut().filter(|b| rows.start <= b.end) {
                last.end = last.end.max(rows.end);
            } else {
                blocks.push(rows);
            }
        }
        blocks
    }

    pub(super) fn move_line_up(
        &mut self,
        _: &MoveLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_lines(false, window, cx);
    }

    pub(super) fn move_line_down(
        &mut self,
        _: &MoveLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_lines(true, window, cx);
    }

    fn move_lines(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut edits = Vec::new();
        let mut after: Vec<_> = self.selections.iter().copied().collect();
        let lines = self.text.lines_len();
        let limit = lines - usize::from(self.text.line_len(lines - 1) == 0);
        for block in self.row_blocks() {
            if block.end > limit || (down && block.end == limit) || (!down && block.start == 0) {
                continue;
            }
            let other = if down { block.end } else { block.start - 1 };
            let from = self.text.line_start_offset(block.start);
            let to = self.text.line_end_offset(block.end - 1);
            let content = self.text.slice(from..to);
            let neighbor = self.text.slice_line(other);
            let destination = if down {
                edits.push((
                    from..self.text.line_end_offset(other),
                    format!("{neighbor}\n{content}"),
                ));
                from + neighbor.len() + 1
            } else {
                let start = self.text.line_start_offset(other);
                edits.push((start..to, format!("{content}\n{neighbor}")));
                start
            };
            for sel in &mut after {
                if (from..=to).contains(&sel.start) {
                    sel.start = destination + (sel.start - from);
                    sel.end = (destination + (sel.end - from)).min(self.text.len());
                }
            }
        }
        self.apply_line_edits(edits, after, window, cx);
    }

    pub(super) fn toggle_line_comment(
        &mut self,
        _: &ToggleLineComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marker = match self.language_name().as_ref() {
            "rust" | "java" | "kotlin" | "c" | "cpp" | "csharp" | "go" | "php" | "swift"
            | "javascript" | "typescript" | "tsx" | "jsx" | "scala" | "zig" => "//",
            "bash" | "shell" | "python" | "ruby" | "yaml" | "toml" | "cmake" | "make"
            | "elixir" | "graphql" | "powershell" => "#",
            "sql" | "lua" => "--",
            _ => return,
        };
        let blocks = self.row_blocks();
        let mut remove = false;
        for row in blocks.iter().cloned().flatten() {
            let line = self.text.slice_line(row).to_string();
            let trimmed = line.trim_start();
            if !trimmed.is_empty() {
                remove = trimmed.starts_with(marker);
                if !remove {
                    break;
                }
            }
        }

        let mut edits = Vec::new();
        let mut shifts = Vec::new();
        let mut delta = 0isize;
        for block in blocks {
            let start = self.text.line_start_offset(block.start);
            let end = self.text.line_end_offset(block.end - 1);
            let mut replacement = String::new();
            for row in block.clone() {
                if row != block.start {
                    replacement.push('\n');
                }
                let line = self.text.slice_line(row).to_string();
                let offset = self.text.line_start_offset(row);
                if remove {
                    let trimmed = line.trim_start();
                    if let Some(suffix) = trimmed.strip_prefix(marker) {
                        let at = line.len() - trimmed.len();
                        let rest = suffix.strip_prefix(' ').unwrap_or(suffix);
                        let len = trimmed.len() - rest.len();
                        replacement.push_str(&line[..at]);
                        replacement.push_str(rest);
                        delta -= len as isize;
                        shifts.push((offset + at, len, delta));
                        continue;
                    }
                } else {
                    replacement.push_str(marker);
                    replacement.push(' ');
                    delta += (marker.len() + 1) as isize;
                    shifts.push((offset, 0, delta));
                }
                replacement.push_str(&line);
            }
            edits.push((start..end, replacement));
        }
        // Track both ends independently. A selection that ends at column zero
        // must stay before any comment inserted on that next line.
        let translate = |offset: usize, hold_start: bool| {
            let i =
                shifts.partition_point(|&(at, _, _)| at < offset || (at == offset && !hold_start));
            if i == 0 {
                return offset;
            }
            let (at, removed, shift) = shifts[i - 1];
            offset.max(at + removed).saturating_add_signed(shift)
        };
        let mut after: Vec<_> = self.selections.iter().copied().collect();
        for sel in &mut after {
            if sel.is_empty() {
                let row = self.text.offset_to_point(sel.start).row;
                let mut pos = translate(sel.start, false);
                if after_single_line(&self.text, row) && self.selections.is_single() {
                    let start = translate(self.text.line_start_offset(row), true);
                    let next = self.text.slice_line(row + 1);
                    let mut column = (pos - start).min(next.len());
                    while !next.is_char_boundary(column) {
                        column -= 1;
                    }
                    pos = translate(self.text.line_start_offset(row + 1), true) + column;
                }
                sel.place_at(pos, None);
            } else {
                sel.start = translate(sel.start, true);
                sel.end = translate(sel.end, true);
            }
        }
        self.apply_line_edits(edits, after, window, cx);
    }
}

fn after_single_line(text: &super::Rope, row: usize) -> bool {
    row + 1 < text.lines_len() && text.slice_line(row).chars().any(|c| !c.is_whitespace())
}
