//! Visual mode of the diff pane (`v` and `V`): where a selection is, how its
//! end moves within lines, and the text it covers.

use crate::cursor::{Cursor, Rows};
use differ::git::{DiffLine, LineKind};
use eframe::egui;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `v`: from character to character.
    Chars,
    /// `V`: whole lines.
    Lines,
}

/// A key that starts, changes or ends the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Start selecting, switch the kind, or end if it is this kind already.
    Toggle(Kind),
    /// Go to the other end.
    Swap,
    Copy,
    Leave,
}

/// Movement of the cursor by characters and words. Counts are already applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Columns(i64),
    /// To the start of the next (positive) or previous word.
    Words(i64),
    WordEnds(u32),
    LineStart,
    FirstText,
    LineEnd,
}

/// The state of visual mode. The moving end is on the row of the cursor.
pub struct Visual {
    pub file: egui::Id,
    pub kind: Kind,
    /// Side by side, the column of code being selected.
    pub right: bool,
    /// The end that stays, and its column.
    pub anchor: Cursor,
    pub anchor_column: usize,
    /// Column (in characters) the moving end wants to be in. Shorter lines
    /// have it on their last character; `usize::MAX` stays at the line end.
    pub column: usize,
    /// Whether the anchor and the moving end are on a fold.
    pub on_fold: (bool, bool),
}

/// A character that was clicked or left, for `v` to start from.
pub struct Mark {
    pub file: egui::Id,
    pub line: Cursor,
    pub column: usize,
    /// It is in the right half when side by side.
    pub right: bool,
}

/// A line of the diff and a column in it.
type Position = (usize, usize);

/// What is selected, in document order. Columns are characters; the last one
/// is included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub kind: Kind,
    /// Only one side of a side-by-side view: the right (new) one or not.
    pub side: Option<bool>,
    pub start: Position,
    pub end: Position,
    /// The character under the cursor, unless it is on a fold.
    pub head: Option<Position>,
}

fn on_side(kind: LineKind, side: Option<bool>) -> bool {
    match kind {
        LineKind::Context => true,
        LineKind::Added => side != Some(false),
        LineKind::Removed => side != Some(true),
        LineKind::Note => false,
    }
}

impl Selection {
    pub fn covers(&self, line: usize) -> bool {
        (self.start.0..=self.end.0).contains(&line)
    }

    /// The selected bytes of diff line `line`, if it is part of the selection.
    pub fn bytes(&self, lines: &[DiffLine], line: usize) -> Option<Range<usize>> {
        let shown = lines.get(line)?;
        if !self.covers(line) || !on_side(shown.kind, self.side) {
            return None;
        }
        let text = shown.text.as_str();
        let chars = self.kind == Kind::Chars;
        let start = if chars && line == self.start.0 {
            byte_at(text, self.start.1)
        } else {
            0
        };
        let end = if chars && line == self.end.0 {
            byte_at(text, self.end.1.saturating_add(1))
        } else {
            text.len()
        };
        Some(start..end.max(start))
    }

    /// The selected text and the number of lines it is from. Folded lines
    /// inside the selection are part of it.
    pub fn text(&self, lines: &[DiffLine]) -> (String, usize) {
        let parts: Vec<&str> = (self.start.0..=self.end.0)
            .filter_map(|line| Some(&lines[line].text[self.bytes(lines, line)?]))
            .collect();
        (parts.join("\n"), parts.len())
    }
}

/// Byte offset of the character at `column`, or the end of `text`.
pub fn byte_at(text: &str, column: usize) -> usize {
    if column >= text.len() {
        return text.len();
    }
    text.char_indices()
        .nth(column)
        .map_or(text.len(), |(byte, _)| byte)
}

/// The character drawn `x` from the start of `text`, or `usize::MAX` after its
/// end. `width` is that of one character; tabs are four spaces.
pub fn char_at(text: &str, x: f32, mut width: impl FnMut(char) -> f32) -> usize {
    let mut end = 0.0;
    text.chars()
        .position(|c| {
            end += if c == '\t' {
                4.0 * width(' ')
            } else {
                width(c)
            };
            x < end
        })
        .unwrap_or(usize::MAX)
}

fn first_text(text: &str) -> usize {
    text.chars().position(|c| !c.is_whitespace()).unwrap_or(0)
}

/// `column`, or the last one of `text`.
fn clamp(text: &str, column: usize) -> usize {
    if column < text.len() && text.is_ascii() {
        return column;
    }
    column.min(text.chars().count().saturating_sub(1))
}

/// Vim's kinds of characters: a word is a run of one kind other than space.
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// The shown rows as text to move through, on one side if side by side.
#[derive(Clone, Copy)]
pub struct Text<'a> {
    pub view: &'a Rows<'a>,
    pub side: Option<bool>,
}

impl Text<'_> {
    /// The diff line `row` shows on this side; `None` for folds, notes and
    /// rows with nothing on this side.
    pub fn line(&self, row: usize) -> Option<usize> {
        let shown = self.view.rows.get(row)?;
        let line = if self.side == Some(true) {
            shown.right
        } else {
            shown.left
        };
        line.filter(|&line| {
            shown.gap.is_none() && on_side(self.view.diff.rows[line].kind, self.side)
        })
    }

    fn text(&self, line: usize) -> &str {
        &self.view.diff.rows[line].text
    }

    /// The closest row after (or before) `row` with text on this side.
    fn neighbour(&self, row: usize, forward: bool) -> Option<usize> {
        if forward {
            (row + 1..self.view.rows.len()).find(|&row| self.line(row).is_some())
        } else {
            (0..row).rev().find(|&row| self.line(row).is_some())
        }
    }

    /// Where selecting starts in `row` without a known column.
    pub fn first_column(&self, row: usize) -> usize {
        self.line(row).map_or(0, |line| first_text(self.text(line)))
    }

    /// The column the cursor is really in when it wants to be in `column`.
    pub fn column(&self, row: usize, column: usize) -> usize {
        self.line(row)
            .map_or(0, |line| clamp(self.text(line), column))
    }

    /// First and last position that an end on `row` adds to a selection: one
    /// character, or all lines of a fold.
    fn reach(&self, row: usize, column: usize) -> (Position, Position) {
        if let Some(line) = self.line(row) {
            let position = (line, clamp(self.text(line), column));
            return (position, position);
        }
        if self.view.rows[row].gap.is_some() {
            let hidden = self.view.hidden(row);
            let last = hidden.end.saturating_sub(1).max(hidden.start);
            return ((hidden.start, 0), (last, usize::MAX));
        }
        // Nothing on this side: up to the closest text towards the other end.
        let after = self.neighbour(row, true).and_then(|row| self.line(row));
        let before = self.neighbour(row, false).and_then(|row| self.line(row));
        let after = after.unwrap_or(self.view.diff.rows.len());
        ((after, 0), before.map_or((0, 0), |line| (line, usize::MAX)))
    }

    /// The selection from `anchor` to `head`, both rows with a column.
    pub fn select(&self, kind: Kind, anchor: Position, head: Position) -> Selection {
        let (first, last) = self.reach(anchor.0, anchor.1);
        let (from, to) = self.reach(head.0, head.1);
        Selection {
            kind,
            side: self.side,
            start: first.min(from),
            end: last.max(to),
            head: self.line(head.0).map(|_| from),
        }
    }

    /// Move from `row` and `column` within the text, on to other lines for
    /// words. Folds are passed over.
    pub fn step(&self, (row, column): Position, step: Step) -> Position {
        let Some(line) = self.line(row) else {
            // Only words lead away from a row without text.
            let next = match step {
                Step::Words(count) => self.neighbour(row, count > 0),
                Step::WordEnds(_) => self.neighbour(row, true),
                _ => None,
            };
            return next.map_or((row, column), |row| (row, self.first_column(row)));
        };
        let text = self.text(line);
        let column = clamp(text, column);
        match step {
            Step::Columns(count) => {
                let target = (column as i64 + count).max(0) as usize;
                (row, clamp(text, target))
            }
            Step::LineStart => (row, 0),
            Step::FirstText => (row, first_text(text)),
            Step::LineEnd => (row, usize::MAX),
            Step::Words(count) => self.repeat((row, column), count.unsigned_abs(), |walk| {
                if count > 0 {
                    walk.next_word();
                } else {
                    walk.previous_word();
                }
            }),
            Step::WordEnds(count) => {
                self.repeat((row, column), count.into(), |walk| walk.word_end())
            }
        }
    }

    fn repeat(
        &self,
        (row, column): Position,
        count: u64,
        step: impl Fn(&mut Walk<'_, '_>),
    ) -> Position {
        let mut walk = Walk {
            text: self,
            row,
            column,
            chars: self.chars(row),
        };
        for _ in 0..count {
            let before = (walk.row, walk.column);
            step(&mut walk);
            if (walk.row, walk.column) == before {
                break;
            }
        }
        (walk.row, walk.column)
    }

    fn chars(&self, row: usize) -> Vec<char> {
        self.line(row)
            .map_or_else(Vec::new, |line| self.text(line).chars().collect())
    }
}

/// A position moving by words. Keeps the characters of its line, which can be
/// very long.
struct Walk<'a, 'b> {
    text: &'a Text<'b>,
    row: usize,
    column: usize,
    chars: Vec<char>,
}

impl Walk<'_, '_> {
    /// Go to the start of the next line, or the end of the previous one. At
    /// the end of the file, stay on the last (or first) character.
    fn change_line(&mut self, forward: bool) -> bool {
        let Some(row) = self.text.neighbour(self.row, forward) else {
            self.column = if forward {
                self.chars.len().saturating_sub(1)
            } else {
                0
            };
            return false;
        };
        self.row = row;
        self.chars = self.text.chars(row);
        self.column = if forward { 0 } else { self.chars.len() };
        true
    }

    /// The kind of the character `ahead` of this column.
    fn class(&self, ahead: usize) -> Option<u8> {
        self.chars.get(self.column + ahead).map(|&c| class(c))
    }

    fn next_word(&mut self) {
        if let Some(kind) = self.class(0).filter(|&kind| kind != 0) {
            while self.class(0) == Some(kind) {
                self.column += 1;
            }
        }
        loop {
            while self.class(0) == Some(0) {
                self.column += 1;
            }
            // An empty line counts as a word.
            if self.column < self.chars.len() || !self.change_line(true) || self.chars.is_empty() {
                return;
            }
        }
    }

    fn word_end(&mut self) {
        self.column += 1;
        loop {
            while self.class(0) == Some(0) {
                self.column += 1;
            }
            if let Some(kind) = self.class(0) {
                while self.class(1) == Some(kind) {
                    self.column += 1;
                }
                return;
            }
            if !self.change_line(true) {
                return;
            }
        }
    }

    fn previous_word(&mut self) {
        loop {
            while self.column > 0 && class(self.chars[self.column - 1]) == 0 {
                self.column -= 1;
            }
            if self.column > 0 {
                self.column -= 1;
                let kind = class(self.chars[self.column]);
                while self.column > 0 && class(self.chars[self.column - 1]) == kind {
                    self.column -= 1;
                }
                return;
            }
            if !self.change_line(false) || self.chars.is_empty() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use differ::{git::FileDiff, view::DisplayRow};

    fn diff(lines: &[(LineKind, &str)]) -> FileDiff {
        FileDiff {
            rows: lines
                .iter()
                .map(|&(kind, text)| DiffLine {
                    old: None,
                    new: None,
                    text: text.into(),
                    kind,
                })
                .collect(),
            summary: None,
        }
    }

    fn view<'a>(rows: &'a [DisplayRow], diff: &'a FileDiff) -> Rows<'a> {
        Rows {
            rows,
            diff,
            wrapped: None,
            line_height: 20.0,
            spacing: 0.0,
            viewport: 200.0,
        }
    }

    fn row(left: Option<usize>, right: Option<usize>) -> DisplayRow {
        DisplayRow {
            left,
            right,
            gap: None,
        }
    }

    use LineKind::{Added, Context, Note, Removed};

    #[test]
    fn words_go_on_to_the_next_line_like_in_vim() {
        let diff = diff(&[
            (Context, "  let a_b = f(x);"),
            (Context, ""),
            (Context, "größe  "),
        ]);
        let rows: Vec<_> = (0..3).map(|line| row(Some(line), None)).collect();
        let view = view(&rows, &diff);
        let text = Text {
            view: &view,
            side: None,
        };
        let walk = |mut at: Position, step: Step| {
            let mut seen = Vec::new();
            loop {
                let next = text.step(at, step);
                if next == at {
                    return seen;
                }
                at = next;
                seen.push(at);
            }
        };
        let starts = [(0, 6), (0, 10), (0, 12), (0, 13), (0, 14), (0, 15), (1, 0)];
        let mut forward = starts.to_vec();
        forward.extend([(2, 0), (2, 6)]);
        assert_eq!(walk((0, 2), Step::Words(1)), forward);
        let mut back = vec![(2, 0)];
        back.extend(starts.iter().rev());
        back.extend([(0, 2), (0, 0)]);
        assert_eq!(walk((2, 6), Step::Words(-1)), back);
        assert_eq!(
            walk((0, 2), Step::WordEnds(1)),
            [
                (0, 4),
                (0, 8),
                (0, 10),
                (0, 12),
                (0, 13),
                (0, 14),
                (0, 16),
                (2, 4),
                (2, 6)
            ]
        );
        assert_eq!(text.step((0, 2), Step::Words(3)), (0, 12));
        assert_eq!(text.step((2, 0), Step::Columns(99)), (2, 6));
        assert_eq!(text.step((0, 5), Step::Columns(-99)), (0, 0));
        assert_eq!(text.step((0, 9), Step::FirstText), (0, 2));
    }

    #[test]
    fn characters_are_selected_in_both_directions() {
        let diff = diff(&[(Context, "größe"), (Note, "No newline"), (Context, "")]);
        let rows: Vec<_> = (0..3).map(|line| row(Some(line), None)).collect();
        let view = view(&rows, &diff);
        let text = Text {
            view: &view,
            side: None,
        };
        let down = text.select(Kind::Chars, (0, 2), (0, 3));
        assert_eq!(down.text(&diff.rows), ("öß".into(), 1));
        let up = text.select(Kind::Chars, (0, 3), (0, 2));
        assert_eq!((up.start, up.end), (down.start, down.end));
        // Notes are not part of the file.
        let all = text.select(Kind::Chars, (2, 0), (0, 1));
        assert_eq!(all.text(&diff.rows), ("röße\n".into(), 2));
        let lines = text.select(Kind::Lines, (0, 3), (0, 3));
        assert_eq!(lines.text(&diff.rows), ("größe".into(), 1));
    }

    #[test]
    fn clicks_find_the_character_drawn_there() {
        let wide = |c| if c == '😀' { 2.0 } else { 1.0 };
        let at = |x| char_at("\ta\t😀b", x, wide);
        assert_eq!(
            [0.0, 3.9, 4.5, 5.1, 8.9, 9.1, 10.9, 11.5].map(at),
            [0, 0, 1, 2, 2, 3, 3, 4]
        );
        assert_eq!(at(12.0), usize::MAX);
        assert_eq!(char_at("", 0.0, wide), usize::MAX);
    }

    #[test]
    fn counted_words_are_quick_in_huge_lines() {
        let line = "ab ".repeat(300_000);
        let diff = diff(&[(Context, &line)]);
        let rows = [row(Some(0), None)];
        let view = view(&rows, &diff);
        let text = Text {
            view: &view,
            side: None,
        };
        let start = std::time::Instant::now();
        assert_eq!(text.step((0, 0), Step::Words(99_999)), (0, 299_997));
        assert_eq!(text.step((0, 299_997), Step::Words(-99_999)), (0, 0));
        assert_eq!(text.step((0, 0), Step::WordEnds(99_999)), (0, 299_995));
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn folds_are_selected_whole() {
        let diff = diff(&[
            (Context, "a1"),
            (Context, "b1"),
            (Context, "c1"),
            (Context, "d1"),
        ]);
        let fold = DisplayRow {
            left: None,
            right: None,
            gap: Some(2),
        };
        let rows = [row(Some(0), None), fold, row(Some(3), None)];
        let view = view(&rows, &diff);
        let text = Text {
            view: &view,
            side: None,
        };
        let across = text.select(Kind::Chars, (0, 1), (2, 0));
        assert_eq!(across.text(&diff.rows), ("1\nb1\nc1\nd".into(), 4));
        let onto = text.select(Kind::Chars, (2, 0), (1, 0));
        assert_eq!(onto.text(&diff.rows), ("b1\nc1\nd".into(), 3));
        assert_eq!(onto.head, None);
    }

    #[test]
    fn side_by_side_only_one_side_is_selected() {
        let diff = diff(&[
            (Context, "a"),
            (Removed, "old 1"),
            (Removed, "old 2"),
            (Added, "new 1"),
            (Context, "z"),
        ]);
        let rows = [
            row(Some(0), Some(0)),
            row(Some(1), Some(3)),
            row(Some(2), None),
            row(Some(4), Some(4)),
        ];
        let view = view(&rows, &diff);
        let select = |right, from, to| {
            let text = Text {
                view: &view,
                side: Some(right),
            };
            text.select(Kind::Lines, (from, 0), (to, 0))
                .text(&diff.rows)
                .0
        };
        assert_eq!(select(true, 0, 3), "a\nnew 1\nz");
        assert_eq!(select(false, 0, 3), "a\nold 1\nold 2\nz");
        // The last row has nothing on the right.
        assert_eq!(select(true, 0, 2), "a\nnew 1");
        assert_eq!(select(true, 3, 2), "z");
    }
}
