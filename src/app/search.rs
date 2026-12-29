//! Single-line search text. Offsets in the model are UTF-8 boundaries;
//! the operating system's text/IME protocol uses UTF-16 code units.
use std::ops::Range;

const MAX_CHARS: usize = 96;

#[derive(Clone, Debug, Default)]
pub(super) struct SearchText {
    text: String,
    head: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
}

impl SearchText {
    pub(super) fn text(&self) -> &str { &self.text }
    pub(super) fn is_empty(&self) -> bool { self.text.is_empty() }
    pub(super) fn head(&self) -> usize { self.head }
    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub(super) fn reversed(&self) -> bool { self.head < self.anchor }
    pub(super) fn to_utf16(&self, range: Range<usize>) -> Range<usize> {
        let units = |index| self.text[..index].encode_utf16().count();
        units(range.start)..units(range.end)
    }
    pub(super) fn from_utf16(&self, range: Range<usize>) -> Range<usize> {
        let start = byte_offset(&self.text, range.start);
        start..byte_offset(&self.text, range.end).max(start)
    }
    pub(super) fn marked_utf16(&self) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.to_utf16(range))
    }
    pub(super) fn clear(&mut self) { *self = Self::default(); }
    pub(super) fn unmark(&mut self) { self.marked = None; }
    pub(super) fn select_all(&mut self) {
        self.unmark();
        self.anchor = 0;
        self.head = self.text.len();
    }
    pub(super) fn set_selection_utf16(&mut self, range: Range<usize>) {
        let range = self.from_utf16(range);
        self.anchor = range.start;
        self.head = range.end;
    }
    pub(super) fn set_caret(&mut self, index: usize, extend: bool) {
        let mut index = index.min(self.text.len());
        while !self.text.is_char_boundary(index) { index -= 1; }
        if !extend { self.anchor = index; }
        self.head = index;
    }
    pub(super) fn selected_text(&self) -> &str { &self.text[self.selection()] }

    fn prev(&self) -> usize {
        self.text[..self.head].char_indices().next_back().map_or(0, |(i, _)| i)
    }
    fn next(&self) -> usize {
        self.head + self.text[self.head..].chars().next().map_or(0, char::len_utf8)
    }
    pub(super) fn move_caret(&mut self, key: &str, extend: bool) {
        self.unmark();
        let selection = self.selection();
        let index = match key {
            "home" => 0,
            "end" => self.text.len(),
            "left" if !extend && !selection.is_empty() => selection.start,
            "right" if !extend && !selection.is_empty() => selection.end,
            "left" => self.prev(),
            "right" => self.next(),
            _ => return,
        };
        self.set_caret(index, extend);
    }

    pub(super) fn erase(&mut self, backwards: bool) {
        self.unmark();
        let mut range = self.selection();
        if range.is_empty() {
            range = if backwards { self.prev()..self.head } else { self.head..self.next() };
        }
        self.replace_bytes(range, "");
    }

    /// A native IME commit replaces its previous marked text, not appends to it.
    pub(super) fn replace(&mut self, range_utf16: Option<Range<usize>>, text: &str) {
        let range = range_utf16.map(|range| self.from_utf16(range))
            .or_else(|| self.marked.clone()).unwrap_or_else(|| self.selection());
        self.replace_bytes(range, text);
    }
    pub(super) fn mark(&mut self, range_utf16: Option<Range<usize>>, text: &str,
                        selected_utf16: Option<Range<usize>>) {
        let range = range_utf16.map(|range| self.from_utf16(range))
            .or_else(|| self.marked.clone()).unwrap_or_else(|| self.selection());
        let inserted = self.replace_bytes(range, text);
        if inserted.is_empty() { return; }
        if let Some(selected) = selected_utf16 {
            let replacement = &self.text[inserted.clone()];
            self.anchor = inserted.start + byte_offset(replacement, selected.start);
            self.head = inserted.start + byte_offset(replacement, selected.end);
        }
        self.marked = Some(inserted);
    }
    fn replace_bytes(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        let retained = self.text[..range.start].chars().count() + self.text[range.end..].chars().count();
        // A clipboard or IME can contain newlines, controls or a huge string.
        // Keep the field single-line, bounded and at valid UTF-8 boundaries.
        let clean: String = text.chars().filter(|c| !c.is_control())
            .take(MAX_CHARS.saturating_sub(retained)).collect();
        let start = range.start;
        self.text.replace_range(range, &clean);
        let end = start + clean.len();
        self.head = end;
        self.anchor = end;
        self.marked = None;
        start..end
    }
}

fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > utf16 { return i; }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_edits_without_corrupting_unicode_or_selection() {
        let mut s = SearchText::default();
        s.replace(None, "Việt 🎨");
        assert_eq!(s.text(), "Việt 🎨");
        assert_eq!(s.to_utf16(s.selection()), 7..7);
        s.erase(true);
        assert_eq!(s.text(), "Việt ");
        s.move_caret("home", false);
        s.move_caret("right", true);
        assert_eq!(s.selected_text(), "V");
        s.replace(None, "T");
        assert_eq!(s.text(), "Tiệt ");
        s.select_all();
        s.replace(None, "Paint");
        s.move_caret("left", false);
        s.erase(false);
        assert_eq!(s.text(), "Pain");
        s.clear();
        assert!(s.is_empty());
    }
    #[test]
    fn search_ime_updates_replace_composition_and_use_utf16_offsets() {
        let mut s = SearchText::default();
        s.replace(None, "🎨");
        s.mark(None, "v", None);
        s.mark(None, "việ", Some(2..3));
        assert_eq!(s.text(), "🎨việ");
        assert_eq!(s.marked_utf16(), Some(2..5));
        assert_eq!(s.selected_text(), "ệ");
        s.replace(None, "Việt");
        assert_eq!(s.text(), "🎨Việt");
        assert_eq!(s.marked_utf16(), None);
        assert_eq!(s.from_utf16(1..2), 0..4);
    }
    #[test]
    fn search_paste_is_single_line_and_bounded_in_characters() {
        let mut s = SearchText::default();
        s.replace(None, &format!("a\n\tb{}", "ệ".repeat(120)));
        assert_eq!(s.text().chars().count(), MAX_CHARS);
        assert!(s.text().starts_with("abệ"));
        assert!(s.text().chars().all(|c| !c.is_control()));
        s.select_all();
        s.replace(None, "new");
        assert_eq!(s.text(), "new");
    }
}
