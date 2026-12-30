//! What the OS input method sees: the focused field's text with the composition in it.
//!
//! Blood keeps a composition apart from the text until it is committed, and counts UTF-8 bytes.
//! The OS sees one text that contains the composition, and counts UTF-16 units.

use std::ops::Range;

use blood_bridge::ImeState;

use crate::{utf8_to_utf16_offset, utf16_to_utf8_offset};

fn len16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The unfinished text of an input method.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Composition {
    pub(crate) text: String,
    /// UTF-16 range of the field's own text that the composition replaces.
    replaces: Range<usize>,
    /// UTF-16 selection inside `text`.
    selected: Range<usize>,
}

/// A field's own text, when Blood reports it, and its selection.
pub(crate) struct Field<'a> {
    text: Option<&'a str>,
    selection: Range<usize>,
    anchor: u32,
    caret: u32,
}

impl<'a> Field<'a> {
    pub(crate) fn new(ime: &ImeState, text: Option<&'a str>) -> Self {
        let selection = ime.sel_start as usize..ime.sel_end as usize;
        // A masked field reports other text than its offsets count. Then trust only offsets.
        let text = text.filter(|t| {
            let low = ime.selection_anchor.min(ime.selection_caret) as usize;
            let high = ime.selection_anchor.max(ime.selection_caret) as usize;
            t.is_char_boundary(low)
                && t.is_char_boundary(high)
                && utf8_to_utf16_offset(t, low) == selection.start
                && utf8_to_utf16_offset(t, high) == selection.end
        });
        Self {
            text,
            selection,
            anchor: ime.selection_anchor,
            caret: ime.selection_caret,
        }
    }

    /// Byte offsets of a UTF-16 range of the field's own text. Without the text, only the
    /// selection is known.
    pub(crate) fn bytes(&self, range: &Range<usize>) -> (u32, u32) {
        match self.text {
            Some(text) if *range != self.selection => {
                let bytes = byte_range(text, range);
                (bytes.start as u32, bytes.end as u32)
            }
            _ => (self.anchor, self.caret),
        }
    }
}

impl Composition {
    pub(crate) fn is_active(&self) -> bool {
        !self.text.is_empty()
    }

    /// Where the composition is in the text the OS sees.
    pub(crate) fn marked(&self) -> Option<Range<usize>> {
        let start = self.replaces.start;
        self.is_active().then(|| start..start + len16(&self.text))
    }

    pub(crate) fn selection(&self, field: &Field<'_>) -> Range<usize> {
        if self.is_active() {
            let start = self.replaces.start;
            start + self.selected.start..start + self.selected.end
        } else {
            field.selection.clone()
        }
    }

    /// The part of the field's own text that `range` of the text the OS sees stands for. No
    /// range means the composition, or the selection without one.
    pub(crate) fn target(&self, range: Option<Range<usize>>, field: &Field<'_>) -> Range<usize> {
        let Some(range) = range else {
            return if self.is_active() {
                self.replaces.clone()
            } else {
                field.selection.clone()
            };
        };
        let Some(marked) = self.marked() else {
            return range;
        };
        let start = if range.start <= marked.start {
            range.start
        } else if range.start < marked.end {
            self.replaces.start
        } else {
            range.start - marked.end + self.replaces.end
        };
        let end = if range.end <= marked.start {
            range.end
        } else if range.end <= marked.end {
            self.replaces.end
        } else {
            range.end - marked.end + self.replaces.end
        };
        start..end.max(start)
    }

    /// Take the OS's next version of the composition. `range` and `selected` are what it sent.
    pub(crate) fn update(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        field: &Field<'_>,
    ) {
        let replaces = self.target(range.clone(), field);
        let mut next = text.to_owned();
        let mut lead = 0;
        // The OS may replace only a part of the composition.
        if let (Some(range), Some(marked)) = (range, self.marked())
            && range.start >= marked.start
            && range.end <= marked.end
            && range != marked
        {
            lead = range.start - marked.start;
            let part = lead..range.end - marked.start;
            next.clone_from(&self.text);
            next.replace_range(byte_range(&self.text, &part), text);
        }
        let end = lead + len16(text);
        self.selected = selected.map_or(end..end, |r| {
            (lead + r.start).min(end)..(lead + r.end).min(end)
        });
        self.replaces = replaces;
        self.text = next;
    }

    /// UTF-8 selection inside the composition, for Blood.
    pub(crate) fn selected_bytes(&self) -> (u32, u32) {
        let bytes = byte_range(&self.text, &self.selected);
        (bytes.start as u32, bytes.end as u32)
    }

    /// The text the OS sees in `range`, and the range it really covers.
    pub(crate) fn read(
        &self,
        range: Range<usize>,
        field: &Field<'_>,
    ) -> Option<(String, Range<usize>)> {
        let (seen, offset) = match field.text {
            Some(text) => {
                let mut seen = text.to_owned();
                if self.is_active() {
                    seen.replace_range(byte_range(text, &self.replaces), &self.text);
                }
                (seen, 0)
            }
            None => (self.text.clone(), self.marked()?.start),
        };
        let total = len16(&seen);
        let end = range.end.checked_sub(offset)?.min(total);
        let start = range.start.saturating_sub(offset).min(end);
        let part = &seen[byte_range(&seen, &(start..end))];
        Some((part.to_owned(), start + offset..end + offset))
    }
}

/// Where the UTF-16 range `r` of `text` is in its bytes.
fn byte_range(text: &str, r: &Range<usize>) -> Range<usize> {
    utf16_to_utf8_offset(text, r.start)..utf16_to_utf8_offset(text, r.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Привіт 🌸 all";

    /// `TEXT` with the selection at UTF-16 `range`.
    fn field(range: Range<usize>, text: Option<&'static str>) -> Field<'static> {
        let ime = ImeState {
            active: true,
            sel_start: range.start as u32,
            sel_end: range.end as u32,
            selection_anchor: utf16_to_utf8_offset(TEXT, range.start) as u32,
            selection_caret: utf16_to_utf8_offset(TEXT, range.end) as u32,
            ..ImeState::default()
        };
        Field::new(&ime, text)
    }

    #[test]
    fn the_os_sees_the_composition_inside_the_field_text() {
        let f = field(7..9, Some(TEXT));
        let mut c = Composition::default();
        assert_eq!(c.marked(), None);
        assert_eq!(c.selection(&f), 7..9);
        c.update(None, "にほ", Some(1..1), &f);
        assert_eq!(c.marked(), Some(7..9));
        assert_eq!(c.selection(&f), 8..8);
        assert_eq!(c.selected_bytes(), (3, 3));
        assert_eq!(
            c.read(0..99, &f),
            Some(("Привіт にほ all".to_owned(), 0..13))
        );
        assert_eq!(c.read(7..8, &f), Some(("に".to_owned(), 7..8)));
        // Committing with no range, or with the marked range, replaces the old selection.
        assert_eq!(c.target(None, &f), 7..9);
        assert_eq!(c.target(Some(7..9), &f), 7..9);
        assert_eq!(f.bytes(&(7..9)), (13, 17));
        // Text after the composition keeps its own place.
        c.update(None, "にほん", None, &f);
        assert_eq!(c.target(Some(10..14), &f), 9..13);
        assert_eq!(c.target(Some(0..2), &f), 0..2);
    }

    #[test]
    fn a_part_of_the_composition_can_change() {
        let f = field(0..0, Some(TEXT));
        let mut c = Composition::default();
        c.update(None, "abcd", None, &f);
        c.update(Some(1..3), "X", None, &f);
        assert_eq!(c.text, "aXd");
        assert_eq!(c.selection(&f), 2..2);
        assert_eq!(c.target(None, &f), 0..0);
        c.update(None, "", None, &f);
        assert_eq!(c.marked(), None);
    }

    #[test]
    fn a_range_of_committed_text_can_be_composed_again() {
        let f = field(9..9, Some(TEXT));
        let mut c = Composition::default();
        c.update(Some(0..6), "Hi", None, &f);
        assert_eq!(c.target(None, &f), 0..6);
        assert_eq!(f.bytes(&(0..6)), (0, 12));
        assert_eq!(c.read(0..99, &f).map(|r| r.0), Some("Hi 🌸 all".to_owned()));
    }

    #[test]
    fn unknown_or_masked_text_is_never_guessed() {
        for text in [None, Some("•••")] {
            let f = field(7..9, text);
            let mut c = Composition::default();
            assert_eq!(c.read(0..9, &f), None);
            assert_eq!(f.bytes(&(0..3)), (13, 17), "falls back to the selection");
            c.update(None, "か", None, &f);
            assert_eq!(c.read(7..8, &f), Some(("か".to_owned(), 7..8)));
            assert_eq!(c.read(0..3, &f), None);
        }
    }
}
