use crate::input::InputModeKind;
use crate::input::{
    Indent, IndentInline, InputBaseState, Outdent, OutdentInline, RopeExt, cursor::CursorSelection,
    element::TextElement, layout::LastLayout, mode::LayoutMode,
};
use gpui::{
    Bounds, Context, Hsla, Path, PathBuilder, Pixels, SharedString, TextRun, TextStyle, Window,
    point, px,
};
use ropey::RopeSlice;

#[derive(Debug, Copy, Clone)]
pub struct TabSize {
    /// Default is 2
    pub tab_size: usize,
    /// Set true to use `\t` as tab indent, default is false
    pub hard_tabs: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            tab_size: 2,
            hard_tabs: false,
        }
    }
}

impl TabSize {
    pub(super) fn to_string(&self) -> SharedString {
        if self.hard_tabs {
            "\t".into()
        } else {
            " ".repeat(self.tab_size).into()
        }
    }

    /// Count the indent size of the line in spaces.
    pub fn indent_count(&self, line: &RopeSlice) -> usize {
        let mut count = 0;
        let width = self.tab_size.max(1);
        for ch in line.chars() {
            match ch {
                '\t' => count += width - count % width,
                ' ' => count += 1,
                _ => break,
            }
        }
        count
    }
}

impl LayoutMode {
    /// Whether this layout indents blocks.
    ///
    /// Callers gate this on the input being multi-line: indenting a one-line
    /// text field has nothing to indent.
    #[inline]
    pub(super) fn is_indentable(&self) -> bool {
        matches!(
            self,
            LayoutMode::PlainText { .. } | LayoutMode::CodeEditor { .. }
        )
    }

    #[inline]
    pub(super) fn has_indent_guides(&self) -> bool {
        match self {
            LayoutMode::CodeEditor { indent_guides, .. } => *indent_guides,
            _ => false,
        }
    }

    #[inline]
    pub(super) fn tab_size(&self) -> TabSize {
        match self {
            LayoutMode::PlainText { tab, .. } => *tab,
            LayoutMode::CodeEditor { tab, .. } => *tab,
            _ => TabSize::default(),
        }
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    /// A document may use different widths for a level of spaces and a literal tab.
    pub fn display_tab_width(&self) -> usize {
        self.display_tab_width.unwrap_or_else(|| self.mode.tab_size().tab_size)
    }

    pub fn indentation(&self) -> TabSize {
        self.mode.tab_size()
    }
}

impl<M: InputModeKind> TextElement<M> {
    /// Measure the indent width in pixels for given column count.
    fn measure_indent_width(&self, style: &TextStyle, column: usize, window: &Window) -> Pixels {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let layout = window.text_system().shape_line(
            SharedString::from(" ".repeat(column)),
            font_size,
            &[TextRun {
                len: column,
                font: style.font(),
                color: Hsla::default(),
                background_color: None,
                strikethrough: None,
                underline: None,
            }],
            None,
        );

        layout.width
    }

    pub(super) fn layout_indent_guides(
        &self,
        state: &InputBaseState<M>,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        text_style: &TextStyle,
        window: &mut Window,
    ) -> Option<Path<Pixels>> {
        if !state.is_multi_line() || !state.mode.has_indent_guides() {
            return None;
        }

        let indent_width =
            self.measure_indent_width(text_style, state.mode.tab_size().tab_size, window);

        let tab_size = state.mode.tab_size();
        let display_tab = TabSize { tab_size: state.display_tab_width(), ..tab_size };
        let line_height = last_layout.line_height;
        let mut builder = PathBuilder::stroke(px(1.));
        let mut offset_y = last_layout.visible_top;
        let mut last_indents = vec![];

        for (&buffer_line, line_layout) in last_layout
            .visible_buffer_lines
            .iter()
            .zip(last_layout.lines.iter())
        {
            let line = state.text.slice_line(buffer_line);
            let mut current_indents = vec![];
            if line.len() > 0 {
                let indent_count = display_tab.indent_count(&line);
                for offset in (0..indent_count).step_by(tab_size.tab_size) {
                    let x = if indent_count > 0 {
                        indent_width * offset as f32 / tab_size.tab_size as f32
                    } else {
                        px(0.)
                    };

                    let pos = point(x + last_layout.line_number_width, offset_y);

                    builder.move_to(pos);
                    builder.line_to(point(pos.x, pos.y + line_height));
                    current_indents.push(pos.x);
                }
            } else if last_indents.len() > 0 {
                for x in &last_indents {
                    let pos = point(*x, offset_y);
                    builder.move_to(pos);
                    builder.line_to(point(pos.x, pos.y + line_height));
                }
                current_indents = last_indents.clone();
            }

            offset_y += line_layout.wrapped_lines.len() * line_height;
            last_indents = current_indents;
        }

        builder.translate(bounds.origin);
        let path = builder.build().unwrap();
        Some(path)
    }
}

/// Indent guides are a code-editor affordance.
impl InputBaseState<crate::input::EditorMode> {
    /// Set whether to show indent guides, default is true.
    #[doc(hidden)]
    pub fn indent_guides(mut self, indent_guides: bool) -> Self {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        self
    }

    /// Set indent guides at runtime.
    pub fn set_indent_guides(
        &mut self,
        indent_guides: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        cx.notify();
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    pub(super) fn indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // First, try to accept inline completion if present
        if M::accept_inline_completion(self, window, cx) {
            return;
        }
        self.indent(false, window, cx);
    }

    pub(super) fn indent_block(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(true, window, cx);
    }

    pub(super) fn outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(false, window, cx);
    }

    pub(super) fn outdent_block(
        &mut self,
        _: &Outdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(true, window, cx);
    }

    pub(super) fn indent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Indent, block, window, cx);
    }

    pub(super) fn outdent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Outdent, block, window, cx);
    }

    /// Only the suffix after the last tab affects alignment when a literal
    /// tab spans an integral number of levels. Use Rope's character counts
    /// and search for tabs by chunk, including on very long generated lines.
    fn spaces_to_next_stop(&self, caret: usize, width: usize) -> usize {
        let start = self.text.line_start_offset(self.text.offset_to_point(caret).row);
        let prefix = self.text.slice(start..caret);
        let stop = self.display_tab_width().max(1);
        let mut at = prefix.len();
        for chunk in prefix.chunks_at(at).0.reversed() {
            at -= chunk.len();
            if let Some(last) = chunk.rfind('\t') {
                let column = if stop % width == 0 {
                    prefix.slice(at + last + 1..).len_chars()
                } else {
                    prefix.chars().fold(0, |col, c| {
                        if c == '\t' { col + stop - col % stop } else { col + 1 }
                    })
                };
                return width - column % width;
            }
        }
        width - prefix.len_chars() % width
    }

    /// Retain the existing prefix up to the target visual column. If the
    /// target falls inside a tab, preserve the remaining columns as spaces.
    fn block_indent_edit(
        &self,
        start: usize,
        direction: IndentDirection,
        unit: &str,
    ) -> Option<(std::ops::Range<usize>, String)> {
        let stop = self.display_tab_width().max(1);
        let width = self.mode.tab_size().tab_size.max(1);
        if direction == IndentDirection::Indent {
            let mut at = start;
            // Inserting spaces before a wider tab can leave the visible
            // indentation unchanged. Append after the existing indent instead.
            if self.is_code_editor() && width % stop != 0 {
                at += self.text.chars_at(start).take_while(|c| matches!(c, ' ' | '\t')).count();
            }
            return Some((at..at, unit.to_owned()));
        }
        if !self.is_code_editor() {
            return self.text.chars_at(start).take(unit.len()).eq(unit.chars())
                .then(|| (start..start + unit.len(), String::new()));
        }
        let mut end = start;
        let mut column = 0usize;
        let advance = |col: usize, c: char| if c == '\t' { stop - col % stop } else { 1 };
        for c in self.text.chars_at(start).take_while(|c| matches!(c, ' ' | '\t')) {
            column += advance(column, c);
            end += 1;
        }
        if end == start {
            return None;
        }
        let target = column.saturating_sub(width);
        let mut kept = 0;
        let mut from = start;
        for c in self.text.slice(start..end).chars() {
            let next = kept + advance(kept, c);
            if next > target {
                break;
            }
            kept = next;
            from += 1;
        }
        Some((from..end, " ".repeat(target - kept)))
    }

    /// Apply an indent or outdent across all selections as one batch edit.
    ///
    /// A batch keeps the whole operation a single undo transaction (instead of
    /// one push per line) and restores the correct multi-selection extents on
    /// undo/redo.
    fn apply_indent(
        &mut self,
        direction: IndentDirection,
        block: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() || !self.is_multi_line() || !self.mode.is_indentable() {
            cx.propagate();
            return;
        }
        if self.is_code_editor() && self.ime_marked_range.is_some() {
            return;
        }

        let tab = self.mode.tab_size();
        let unit = tab.to_string();
        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let inline = direction == IndentDirection::Indent
            && !block
            && before.iter().all(CursorSelection::is_collapsed);
        let mut edits = Vec::new();
        if inline {
            for sel in &before {
                let caret = sel.cursor_offset();
                let text = if self.is_code_editor() && !tab.hard_tabs {
                    " ".repeat(self.spaces_to_next_stop(caret, tab.tab_size.max(1)))
                } else {
                    unit.to_string()
                };
                edits.push((caret..caret, text));
            }
            edits.sort_unstable_by_key(|(range, _)| range.start);
            edits.dedup_by_key(|(range, _)| range.start);
        } else {
            let mut rows: Vec<_> = before
                .iter()
                .flat_map(|sel| self.selected_rows(sel.start..sel.end))
                .collect();
            rows.sort_unstable();
            rows.dedup();
            for row in rows {
                let start = self.text.line_start_offset(row);
                if let Some(edit) = self.block_indent_edit(start, direction, &unit) {
                    edits.push(edit);
                }
            }
        }

        if edits.is_empty() {
            return;
        }

        // Edits can differ in length. Track cumulative shifts once instead of
        // scanning every edit for every cursor.
        let mut shifts = Vec::with_capacity(edits.len() + 1);
        let mut shift = 0isize;
        shifts.push(shift);
        for (range, text) in &edits {
            shift += text.len() as isize - range.len() as isize;
            shifts.push(shift);
        }
        let remap = |offset: usize, left: bool| {
            let n = edits.partition_point(|(range, _)| {
                range.start < offset || (!left && range.start == offset && range.is_empty())
            });
            let clamped = if n == 0 { offset } else { offset.max(edits[n - 1].0.end) };
            clamped.saturating_add_signed(shifts[n])
        };
        let after: Vec<_> = before
            .iter()
            .copied()
            .map(|mut sel| {
                let was_selected = self.is_code_editor() && !sel.is_empty();
                let whole_lines = was_selected
                    && self.text.offset_to_point(sel.start).column == 0
                    && (sel.end == self.text.len() || self.text.offset_to_point(sel.end).column == 0);
                sel.start = remap(sel.start, whole_lines);
                sel.end = remap(sel.end, was_selected);
                sel.column_anchor = None;
                sel
            })
            .collect();

        self.apply_block_edits(&edits, after, window, cx);
    }

    /// The exclusive end of a selection at column zero belongs to the prior line.
    pub(crate) fn selected_rows(
        &self,
        range: std::ops::Range<usize>,
    ) -> std::ops::RangeInclusive<usize> {
        let first = self.text.offset_to_point(range.start).row;
        let end = self.text.offset_to_point(range.end);
        let last = if self.is_code_editor() && end.row > first && end.column == 0 {
            end.row - 1
        } else {
            end.row
        };
        first..=last
    }

    /// The anchor's syntax cannot tell us whether a newline in the clipboard
    /// belongs to a literal. Leave the whole block alone for ambiguous delimiters
    /// or quotes spanning a line, without parsing a second document on paste.
    fn paste_may_contain_multiline_literal(language: &str, text: &str) -> bool {
        if text.contains("\\\n") || text.contains("\"\"\"") || text.contains("'''") {
            return true;
        }
        let quotes: &[u8] = match language {
            "bash" | "shell" | "sh" | "ruby" | "php" if text.contains("<<") => return true,
            "bash" | "shell" | "sh" | "ruby" | "php" => b"'\"`",
            "javascript" | "typescript" | "jsx" | "tsx" | "go" => b"`",
            // Raw strings can contain arbitrary unescaped double quotes.
            "rust" if text.contains("#\"") => return true,
            "rust" => b"\"",
            _ => return false,
        };
        let mut quote = None;
        let mut bytes = text.bytes();
        while let Some(b) = bytes.next() {
            if let Some(open) = quote {
                if b == b'\n' {
                    return true;
                }
                if b == open {
                    quote = None;
                } else if b == b'\\' && open != b'\'' && language != "go" {
                    bytes.next();
                }
            } else if quotes.contains(&b) {
                quote = Some(b);
            }
        }
        false
    }

    /// Paste a block relative to the insertion point. Keep the clipboard's
    /// original leading whitespace, including any literal tabs.
    pub(super) fn indent_pasted_block(&self, text: &str) -> Option<String> {
        // Bound synchronous clipboard analysis independently of the output size.
        if text.len() > 256 * 1024 {
            return None;
        }
        let (first, rest) = text.split_once('\n')?;
        if !self.mode.is_smart_indent()
            || self.ime_marked_range.is_some()
            || first.trim().is_empty()
            || rest.is_empty()
        {
            return None;
        }
        let anchor = self.active_selection().start;
        let start = self.text.line_start_offset(self.text.offset_to_point(anchor).row);
        let prefix = self.text.slice(start..anchor);
        let LayoutMode::CodeEditor { language, .. } = &self.mode else {
            return None;
        };
        if prefix.len() == 0
            || !prefix.chars().all(|c| matches!(c, ' ' | '\t'))
            || language.config().brackets.is_empty()
            || Self::paste_may_contain_multiline_literal(&language.name(), text)
        {
            return None;
        }
        // Bound the expansion from a long run of leading whitespace pasted
        // across many lines. Fall back to the unchanged block, never truncate.
        let added = prefix.len().checked_mul(rest.lines().count())?;
        if added > 1024 * 1024
            || M::editing_syntax_context(self, anchor) != crate::input::SyntaxContext::Code
        {
            return None;
        }
        let prefix = prefix.to_string();
        let mut out = String::with_capacity(text.len() + added);
        out.push_str(first);
        out.push('\n');
        for line in rest.split_inclusive('\n') {
            if !line.trim().is_empty() {
                out.push_str(&prefix);
            }
            out.push_str(line);
        }
        Some(out)
    }

    pub(super) fn backspace_start(&self, offset: usize) -> usize {
        if self.mode.is_smart_indent()
            && self.ime_marked_range.is_none()
            && offset > 0
            && self.text.byte(offset - 1) == b' '
        {
            let start = self.text.line_start_offset(self.text.offset_to_point(offset).row);
            let mut spaces = 0usize;
            let mut column = 0usize;
            let stop = self.display_tab_width().max(1);
            for ch in self.text.slice(start..offset).chars() {
                match ch {
                    ' ' => {
                        spaces += 1;
                        column += 1;
                    }
                    '\t' => {
                        spaces = 0;
                        column += stop - column % stop;
                    }
                    _ => return self.previous_boundary(offset),
                }
            }
            // Never remove a preceding literal tab to reach an intermediate column.
            let indent = self.mode.tab_size().tab_size.max(1);
            return offset - spaces.min(1 + (column - 1) % indent);
        }
        self.previous_boundary(offset)
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
enum IndentDirection {
    Indent,
    Outdent,
}

#[cfg(test)]
mod tests {
    use ropey::RopeSlice;

    use super::TabSize;

    #[test]
    fn test_tab_size() {
        let tab = TabSize {
            tab_size: 2,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "  ");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "    ");

        let tab = TabSize {
            tab_size: 2,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
    }

    #[test]
    fn test_tab_size_indent_count() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
        assert_eq!(tab.indent_count(&RopeSlice::from("  abc")), 2);
        assert_eq!(tab.indent_count(&RopeSlice::from("    abc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("\tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("  \tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t abc  ")), 5);
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
    }
}

/// Tab size only means something where there is more than one line to indent.
impl<M: crate::input::MultiLineMode> InputBaseState<M> {
    pub fn with_display_tab_width(mut self, columns: usize) -> Self {
        self.display_tab_width = Some(columns.max(1));
        self
    }

    pub fn set_display_tab_width(&mut self, columns: usize, cx: &mut Context<Self>) {
        self.display_tab_width = Some(columns.max(1));
        cx.notify();
    }

    /// Set the tab size for the input.
    #[doc(hidden)]
    pub fn tab_size(mut self, tab: TabSize) -> Self {
        match &mut self.mode {
            LayoutMode::PlainText { tab: t, .. } => *t = tab,
            LayoutMode::CodeEditor { tab: t, .. } => *t = tab,
            _ => {}
        }
        self
    }

    pub fn set_tab_size(&mut self, tab: TabSize, cx: &mut Context<Self>) {
        match &mut self.mode {
            LayoutMode::PlainText { tab: value, .. }
            | LayoutMode::CodeEditor { tab: value, .. } => *value = tab,
            _ => {}
        }
        cx.notify();
    }
}
