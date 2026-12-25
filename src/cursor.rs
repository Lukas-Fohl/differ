//! The diff pane's line cursor: where it is, how it moves, and what the view
//! has to scroll to for it. Pure geometry, drawn and stored by the caller.

use crate::{code_row_at, code_row_top, keys};
use differ::{
    git::{DiffLine, FileDiff},
    view::{self, DisplayRow},
};

/// Rows kept in view above and below the cursor, like Vim's `scrolloff`.
const SCROLL_MARGIN: usize = 3;

/// One keyboard motion in the diff pane. Counts are already applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    /// Down (positive) or up by displayed rows.
    Lines(i64),
    /// To the next (positive) or previous blank line or fold.
    Paragraphs(i64),
    /// To the next (positive) or previous change block.
    Changes(i64),
    /// By this many half pages.
    HalfPages(i64),
    /// By this many pages.
    Pages(i64),
    /// Scroll the view by lines; the cursor only follows to stay in it.
    Scroll(i64),
    /// To the first row, or to a line number of the file.
    Top(Option<usize>),
    /// To the last row.
    Bottom,
    /// Scroll so the cursor is at the top, middle or bottom of the view.
    Place(Place),
    /// Within the text, while selecting. Handled by the caller.
    Text(crate::visual::Step),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Top,
    Center,
    Bottom,
}

/// A keyboard request to scroll the code sideways.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sideways {
    Columns(i64),
    Start,
    /// Show the end of the cursor's line.
    End,
}

/// The layout a cursor was last shown in. When it changes, the cursor's line
/// stays at the same height in the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub split: bool,
    pub full: bool,
    pub rows: usize,
    pub chars_per_line: usize,
    pub zoom: f32,
}

/// Where the cursor of one file is.
#[derive(Clone)]
pub struct Cursor {
    /// Index of the diff line it is on; for a fold, the first hidden line.
    pub line: usize,
    /// Its line number on the side that staging leaves alone, to find it
    /// again when the diff is read anew.
    pub number: Option<usize>,
    /// Hash of its text, to follow it when lines are added above it.
    pub text: u64,
    pub around: Around,
    /// Its own old and new line number.
    pub numbers: (Option<usize>, Option<usize>),
    pub diff: std::sync::Weak<crate::Prepared>,
    pub layout: Layout,
    /// Distance from the top of the view to the top of its row.
    pub height: f32,
}

/// Line number of diff line `line` (or of the closest one before it) on the
/// old or new side.
pub fn side_number(lines: &[DiffLine], line: usize, old: bool) -> Option<usize> {
    lines
        .get(..=line.min(lines.len().checked_sub(1)?))?
        .iter()
        .rev()
        .find_map(|line| if old { line.old } else { line.new })
}

/// The diff line numbered `number` on the old or new side, else the first
/// one after it, else the last line.
pub fn numbered_line(lines: &[DiffLine], number: usize, old: bool) -> usize {
    lines
        .iter()
        .position(|line| (if old { line.old } else { line.new }).is_some_and(|n| n >= number))
        .unwrap_or(lines.len().saturating_sub(1))
}

/// Hash of the text of diff line `line`.
pub fn text_hash(lines: &[DiffLine], line: usize) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    // Enough to tell lines apart, also in minified files.
    let text = lines.get(line).map(|line| line.text.as_bytes());
    text.map(|text| (text.len(), &text[..text.len().min(4096)]))
        .hash(&mut hasher);
    hasher.finish()
}

/// The lines around one, to tell it from others with the same text.
pub type Around = [u64; 6];

pub fn around(lines: &[DiffLine], line: usize) -> Around {
    [-3, -2, -1, 1, 2, 3].map(|distance| {
        line.checked_add_signed(distance)
            .map_or(0, |line| text_hash(lines, line))
    })
}

/// Where the cursor's line is in a diff that was read again: the line with
/// the same text whose surroundings match best, then the one that kept its
/// number on either side, then the closest to where it should be.
pub fn find_again(lines: &[DiffLine], cursor: &Cursor, old: bool) -> usize {
    let expected = if side_number(lines, cursor.line, old) == cursor.number {
        cursor.line
    } else {
        cursor
            .number
            .map_or(0, |number| numbered_line(lines, number, old))
    };
    (0..lines.len())
        .filter(|&line| text_hash(lines, line) == cursor.text)
        .max_by_key(|&line| {
            let alike = around(lines, line)
                .iter()
                .zip(&cursor.around)
                .filter(|(now, before)| now == before)
                .count();
            let shown = &lines[line];
            let numbered = shown.old.is_some() && shown.old == cursor.numbers.0
                || shown.new.is_some() && shown.new == cursor.numbers.1;
            (alike, numbered, std::cmp::Reverse(line.abs_diff(expected)))
        })
        .unwrap_or(expected)
}

impl Cursor {
    /// On diff line `line`; `old` is the side that staging leaves alone.
    pub fn new(
        prepared: &std::sync::Arc<crate::Prepared>,
        line: usize,
        old: bool,
        layout: Layout,
        height: f32,
    ) -> Self {
        let lines = &prepared.diff.rows;
        Self {
            line,
            number: side_number(lines, line, old),
            text: text_hash(lines, line),
            around: around(lines, line),
            numbers: lines.get(line).map_or((None, None), |l| (l.old, l.new)),
            diff: std::sync::Arc::downgrade(prepared),
            layout,
            height,
        }
    }

    /// Find its line in a diff that was read again.
    pub fn follow(&mut self, prepared: &std::sync::Arc<crate::Prepared>, old: bool) {
        let diff = std::sync::Arc::downgrade(prepared);
        if !self.diff.ptr_eq(&diff) {
            let lines = &prepared.diff.rows;
            let line = find_again(lines, self, old);
            *self = Self::new(prepared, line, old, self.layout, self.height);
        }
    }
}

/// The line of the working-tree file to open an editor at for diff line `line`.
pub fn editor_line(lines: &[DiffLine], line: usize) -> usize {
    let line = line.min(lines.len());
    lines[line..]
        .iter()
        .find_map(|line| line.new)
        .or_else(|| lines[..line].iter().rev().find_map(|line| line.new))
        .unwrap_or(1)
}

/// The laid-out rows of the shown diff and the height they are seen through.
#[derive(Clone, Copy)]
pub struct Rows<'a> {
    pub rows: &'a [DisplayRow],
    pub diff: &'a FileDiff,
    /// Cumulative visual lines per row while wrapping.
    pub wrapped: Option<&'a [usize]>,
    pub line_height: f32,
    pub spacing: f32,
    pub viewport: f32,
}

impl Rows<'_> {
    fn last(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    pub fn top(&self, row: usize) -> f32 {
        let row = row.min(self.rows.len());
        code_row_top(row, self.line_height, self.spacing, self.wrapped)
    }

    fn bottom(&self, row: usize) -> f32 {
        self.top(row + 1) - self.spacing
    }

    pub fn at(&self, y: f32) -> usize {
        code_row_at(y, self.line_height, self.spacing, self.wrapped).min(self.last())
    }

    pub fn clamp_offset(&self, offset: f32) -> f32 {
        let content = self.top(self.rows.len()) - self.spacing;
        offset.clamp(0.0, (content - self.viewport).max(0.0))
    }

    fn pitch(&self) -> f32 {
        (self.line_height + self.spacing).max(1.0)
    }

    /// One-line rows that fit in the view.
    fn page(&self) -> usize {
        ((self.viewport / self.pitch()) as usize).max(1)
    }

    fn margin(&self) -> usize {
        SCROLL_MARGIN.min((self.page() - 1) / 2)
    }

    /// The diff line shown by `row`; for a fold, the first hidden one.
    pub fn line_of(&self, row: usize) -> usize {
        let row = row.min(self.last());
        match self.rows.get(row) {
            Some(DisplayRow { gap: Some(_), .. }) => self.hidden(row).start,
            Some(shown) => shown.left.or(shown.right).unwrap_or(0),
            None => 0,
        }
    }

    /// The row showing diff line `line`, or the fold hiding it.
    pub fn row_of(&self, line: usize) -> usize {
        self.rows
            .iter()
            .enumerate()
            .position(|(index, row)| match row.gap {
                Some(_) => self.hidden(index).contains(&line),
                None => row.left == Some(line) || row.right == Some(line),
            })
            .unwrap_or(self.last())
    }

    /// The diff lines hidden by the fold at `row`.
    pub fn hidden(&self, row: usize) -> std::ops::Range<usize> {
        view::gap_lines(self.rows, row, self.diff.rows.len())
    }

    /// First and last row wholly in view at `offset`, or a row taller than the
    /// view.
    pub fn visible(&self, offset: f32) -> (usize, usize) {
        let end = offset + self.viewport + 0.5;
        let mut first = self.at(offset);
        if self.top(first) + 0.5 < offset && self.bottom(first + 1) <= end {
            first = (first + 1).min(self.last());
        }
        let mut last = self.at(end);
        if self.bottom(last) > end {
            last = last.saturating_sub(1);
        }
        (first, last.max(first))
    }

    /// `row`, or the closest row in view at `offset`. With `margin`, also keep
    /// clear of the edges of the view unless they are the edges of the file.
    pub fn keep_in_view(&self, row: usize, offset: f32, margin: bool) -> usize {
        let (top, bottom) = (self.top(row), self.bottom(row));
        let end = offset + self.viewport;
        if bottom - top > self.viewport && top < end && bottom > offset {
            // Taller than the view, so never wholly in it.
            return row;
        }
        let (mut first, mut last) = self.visible(offset);
        if margin && last - first >= 2 * self.margin() {
            if first > 0 {
                first += self.margin();
            }
            if last < self.last() {
                last -= self.margin();
            }
        }
        row.clamp(first, last)
    }

    /// Whether any part of `row` is in view at `offset`.
    pub fn touches(&self, row: usize, offset: f32) -> bool {
        self.top(row) < offset + self.viewport && self.bottom(row) > offset
    }

    /// The scroll offset closest to `offset` that shows `row` with some rows
    /// around it. A row more than a page away is centred instead.
    pub fn reveal(&self, row: usize, offset: f32) -> f32 {
        let (mut top, mut bottom) = (self.top(row), self.bottom(row));
        if bottom < offset - self.viewport || top > offset + 2.0 * self.viewport {
            return self.place(row, Place::Center);
        }
        if bottom - top > self.viewport {
            // Taller than the view: any part of it will do.
            let shown = top < offset + self.viewport && bottom > offset;
            return if shown { offset } else { top };
        }
        let around = (
            self.top(row.saturating_sub(self.margin())),
            self.bottom((row + self.margin()).min(self.last())),
        );
        if around.1 - around.0 <= self.viewport {
            (top, bottom) = around;
        }
        self.clamp_offset(if top < offset {
            top
        } else if bottom > offset + self.viewport {
            bottom - self.viewport
        } else {
            offset
        })
    }

    fn place(&self, row: usize, place: Place) -> f32 {
        let (top, bottom) = (self.top(row), self.bottom(row));
        let margin = self.margin() as f32 * self.pitch();
        self.clamp_offset(match place {
            Place::Top => top - margin,
            Place::Center => (top + bottom - self.viewport) / 2.0,
            Place::Bottom => bottom + margin - self.viewport,
        })
    }

    /// Where the cursor starts out: on the first change in view, else on the
    /// first row in view.
    pub fn start(&self, offset: f32) -> usize {
        let (first, last) = self.visible(offset);
        keys::current_block(self.rows, self.diff, first, last)
            .filter(|&row| row >= first)
            .unwrap_or(first)
    }

    fn blank(&self, row: usize) -> bool {
        let row = &self.rows[row];
        row.gap.is_none()
            && [row.left, row.right]
                .into_iter()
                .flatten()
                .all(|line| self.diff.rows[line].text.trim().is_empty())
    }

    /// The row `}` (or `{`) goes to: the next blank line or fold, else the
    /// end of the file. A run of blank lines counts once.
    pub fn paragraph(&self, row: usize, forward: bool) -> usize {
        let fold = |row: usize| self.rows[row].gap.is_some();
        // `from` is the neighbour of `row` on the side the cursor comes from.
        let stops = |row: usize, from: usize| {
            fold(row) || self.blank(row) && !self.blank(from) && !fold(from)
        };
        if forward {
            (row + 1..self.rows.len())
                .find(|&next| stops(next, next - 1))
                .unwrap_or(self.last())
        } else {
            (0..row)
                .rev()
                .find(|&next| stops(next, next + 1))
                .unwrap_or(0)
        }
    }

    /// Apply `motion` to the cursor (if there is one yet) and scroll offset.
    pub fn apply(&self, motion: Motion, cursor: &mut Option<usize>, offset: &mut f32) {
        if self.rows.is_empty() || matches!(motion, Motion::Text(_)) {
            return;
        }
        if let Motion::Changes(count) = motion {
            let starts = keys::change_block_starts(self.rows, self.diff);
            for _ in 0..count.unsigned_abs().min(starts.len() as u64) {
                let Some((row, top)) = (match self.wrapped {
                    // Variable row heights: work in rows, then convert.
                    Some(_) => {
                        keys::change_jump(&starts, *cursor, self.at(*offset) as f32, 1.0, count > 0)
                            .map(|(row, top)| (row, self.top(top as usize)))
                    }
                    None => keys::change_jump(&starts, *cursor, *offset, self.pitch(), count > 0),
                }) else {
                    break;
                };
                *cursor = Some(row);
                *offset = self.clamp_offset(top);
            }
            return;
        }
        let mut row = cursor.unwrap_or_else(|| self.start(*offset));
        match motion {
            Motion::Lines(count) => {
                for _ in 0..count.unsigned_abs().min(self.rows.len() as u64) {
                    // Read a wrapped line taller than the view piece by piece.
                    let tall = self.bottom(row) - self.top(row) > self.viewport;
                    if count > 0 && tall && self.bottom(row) > *offset + self.viewport + 0.5 {
                        *offset = self.clamp_offset(*offset + self.viewport / 2.0);
                    } else if count < 0 && tall && self.top(row) + 0.5 < *offset {
                        *offset = self.clamp_offset(*offset - self.viewport / 2.0);
                    } else {
                        row = if count > 0 {
                            (row + 1).min(self.last())
                        } else {
                            row.saturating_sub(1)
                        };
                        *offset = self.reveal(row, *offset);
                    }
                }
            }
            Motion::Paragraphs(count) => {
                for _ in 0..count.unsigned_abs().min(self.rows.len() as u64) {
                    row = self.paragraph(row, count > 0);
                }
                *offset = self.reveal(row, *offset);
            }
            Motion::HalfPages(count) | Motion::Pages(count) => {
                let rows = if matches!(motion, Motion::Pages(_)) {
                    self.page().saturating_sub(2)
                } else {
                    self.page() / 2
                };
                let distance = rows.max(1) as f32 * self.pitch() * count as f32;
                let target = self.at(self.top(row) + distance + 0.5);
                row = if target != row {
                    target
                } else if count > 0 {
                    (row + 1).min(self.last())
                } else {
                    row.saturating_sub(1)
                };
                *offset = self.reveal(row, self.clamp_offset(*offset + distance));
            }
            Motion::Scroll(count) => {
                *offset = self.clamp_offset(*offset + count as f32 * self.pitch());
                row = self.keep_in_view(row, *offset, true);
            }
            Motion::Top(number) => {
                row = number.map_or(0, |number| {
                    let old = self.diff.rows.iter().all(|line| line.new.is_none());
                    self.row_of(numbered_line(&self.diff.rows, number, old))
                });
                *offset = self.reveal(row, *offset);
            }
            Motion::Bottom => {
                row = self.last();
                *offset = self.reveal(row, *offset);
            }
            Motion::Place(place) => *offset = self.place(row, place),
            Motion::Changes(_) | Motion::Text(_) => {}
        }
        *cursor = Some(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_follows_its_line_when_lines_are_added_above() {
        let texts = ["a", "b", "c", "d", "e"].map(|text| (Context, text));
        let before = diff(&texts);
        let layout = Layout {
            split: false,
            full: true,
            rows: 5,
            chars_per_line: 0,
            zoom: 1.0,
        };
        let mut cursor = Cursor {
            line: 2,
            number: side_number(&before.rows, 2, false),
            text: text_hash(&before.rows, 2),
            around: around(&before.rows, 2),
            numbers: (before.rows[2].old, before.rows[2].new),
            diff: std::sync::Weak::new(),
            layout,
            height: 0.0,
        };
        assert_eq!(find_again(&before.rows, &cursor, false), 2);
        let mut after = vec![(Added, "x"), (Added, "y")];
        after.extend(texts);
        let after = diff(&after);
        assert_eq!(find_again(&after.rows, &cursor, false), 4);
        // Gone: stay at its line number.
        cursor.text = 0;
        assert_eq!(find_again(&after.rows, &cursor, false), 2);
        assert_eq!(find_again(&[], &cursor, false), 0);
    }
    use differ::git::LineKind::{self, *};

    fn diff(lines: &[(LineKind, &str)]) -> FileDiff {
        let (mut old, mut new) = (0, 0);
        let rows = lines
            .iter()
            .map(|&(kind, text)| {
                old += usize::from(matches!(kind, Context | Removed));
                new += usize::from(matches!(kind, Context | Added));
                DiffLine {
                    old: matches!(kind, Context | Removed).then_some(old),
                    new: matches!(kind, Context | Added).then_some(new),
                    text: text.into(),
                    kind,
                }
            })
            .collect();
        FileDiff {
            rows,
            summary: None,
        }
    }

    /// `rows` seen through a view ten rows high, each 10 points.
    fn rows<'a>(rows: &'a [DisplayRow], diff: &'a FileDiff) -> Rows<'a> {
        Rows {
            rows,
            diff,
            wrapped: None,
            line_height: 9.0,
            spacing: 1.0,
            viewport: 100.0,
        }
    }

    fn step(view: &Rows, motion: Motion, row: usize, offset: f32) -> (usize, f32) {
        let (mut cursor, mut offset) = (Some(row), offset);
        view.apply(motion, &mut cursor, &mut offset);
        (cursor.unwrap(), offset)
    }

    #[test]
    fn lines_scroll_only_near_the_edges_and_stop_at_the_ends() {
        let diff = diff(&[(Context, "x"); 100]);
        let shown = view::display_rows(&diff.rows, false, true);
        let view = rows(&shown, &diff);
        assert_eq!(step(&view, Motion::Lines(1), 2, 0.0), (3, 0.0));
        // Three rows stay in view below the cursor.
        let (row, offset) = step(&view, Motion::Lines(1), 6, 0.0);
        assert_eq!((row, offset), (7, 9.0));
        assert_eq!(step(&view, Motion::Lines(-9), 5, 0.0), (0, 0.0));
        let (row, offset) = step(&view, Motion::Lines(500), 5, 0.0);
        assert_eq!((row, offset), (99, 899.0));
        assert_eq!(step(&view, Motion::Lines(1), 99, 899.0), (99, 899.0));
        assert_eq!(step(&view, Motion::Bottom, 5, 0.0), (99, 899.0));
        assert_eq!(step(&view, Motion::Top(None), 99, 899.0), (0, 0.0));
        // Far targets are centred.
        let (row, offset) = step(&view, Motion::Top(Some(51)), 0, 0.0);
        assert_eq!(row, 50);
        assert!((offset - 454.5).abs() < 1.0, "{offset}");
    }

    #[test]
    fn pages_and_scrolling_keep_the_cursor_in_view() {
        let diff = diff(&[(Context, "x"); 100]);
        let shown = view::display_rows(&diff.rows, false, true);
        let view = rows(&shown, &diff);
        assert_eq!(step(&view, Motion::HalfPages(1), 4, 0.0), (9, 50.0));
        assert_eq!(step(&view, Motion::HalfPages(-1), 9, 50.0), (4, 0.0));
        // At the end the cursor goes on to the last row, as in Vim.
        assert_eq!(step(&view, Motion::HalfPages(1), 96, 899.0), (99, 899.0));
        assert_eq!(step(&view, Motion::Scroll(1), 5, 0.0), (5, 10.0));
        assert_eq!(step(&view, Motion::Scroll(5), 5, 0.0), (8, 50.0));
        let (_, offset) = step(&view, Motion::Place(Place::Top), 50, 460.0);
        assert_eq!(offset, 470.0);
        // Everything fits: only the cursor moves.
        let short = rows(&shown[..8], &diff);
        assert_eq!(step(&short, Motion::HalfPages(1), 0, 0.0), (5, 0.0));
    }

    #[test]
    fn paragraphs_stop_at_blank_lines_and_folds() {
        let mut lines = vec![
            (Context, "a"),
            (Context, ""),
            (Context, "  "),
            (Removed, "b"),
            (Added, "c"),
            (Added, "\t"),
            (Context, "d"),
        ];
        lines.extend([(Context, "e"); 10]);
        let diff = diff(&lines);
        let full = view::display_rows(&diff.rows, false, true);
        let view = rows(&full, &diff);
        assert_eq!(view.paragraph(0, true), 1);
        // From inside a run of blank lines to the next run.
        assert_eq!(view.paragraph(1, true), 5);
        assert_eq!(view.paragraph(5, true), 16);
        assert_eq!(view.paragraph(16, false), 5);
        assert_eq!(view.paragraph(5, false), 2);
        assert_eq!(view.paragraph(2, false), 0);
        // Folded: the fold at the end is a stop.
        let folded = view::display_rows(&diff.rows, false, false);
        let gap = folded.iter().position(|row| row.gap.is_some()).unwrap();
        assert_eq!(rows(&folded, &diff).paragraph(5, true), gap);
        // Side by side, a row is blank only if both of its lines are.
        let split = view::display_rows(&diff.rows, true, true);
        let view = rows(&split, &diff);
        assert_eq!(view.paragraph(1, true), 4);
    }

    #[test]
    fn a_line_is_found_in_every_layout() {
        let mut lines = vec![(Context, "x"); 20];
        lines.extend([(Removed, "a"), (Removed, "b"), (Added, "c")]);
        lines.extend([(Context, "x"); 20]);
        let diff = diff(&lines);
        for split in [false, true] {
            for full in [false, true] {
                let shown = view::display_rows(&diff.rows, split, full);
                let view = rows(&shown, &diff);
                for line in 0..diff.rows.len() {
                    let row = view.row_of(line);
                    let shown = &shown[row];
                    assert!(
                        shown.left == Some(line)
                            || shown.right == Some(line)
                            || view.hidden(row).contains(&line),
                        "{line} {split} {full}"
                    );
                }
                for row in 0..shown.len() {
                    assert_eq!(view.row_of(view.line_of(row)), row);
                }
            }
        }
        assert_eq!(side_number(&diff.rows, 21, false), Some(20));
        assert_eq!(side_number(&diff.rows, 22, false), Some(21));
        assert_eq!(numbered_line(&diff.rows, 21, false), 22);
        assert_eq!(numbered_line(&diff.rows, 21, true), 20);
        assert_eq!(numbered_line(&diff.rows, 900, false), 42);
        // A removed line opens the editor at what replaced it.
        assert_eq!(editor_line(&diff.rows, 20), 21);
        assert_eq!(editor_line(&diff.rows, 42), 41);
    }

    #[test]
    fn tall_wrapped_rows_are_read_piece_by_piece() {
        let diff = diff(&[(Context, "x"); 3]);
        let shown = view::display_rows(&diff.rows, false, true);
        // The middle row is 40 lines high.
        let offsets = [0, 1, 41, 42];
        let view = Rows {
            wrapped: Some(&offsets),
            ..rows(&shown, &diff)
        };
        let (mut cursor, mut offset) = (Some(0), 0.0);
        let mut seen = Vec::new();
        for _ in 0..20 {
            view.apply(Motion::Lines(1), &mut cursor, &mut offset);
            seen.push((cursor.unwrap(), offset));
        }
        assert!(seen.iter().filter(|(row, _)| *row == 1).count() >= 5);
        assert!(
            seen.windows(2).all(|w| w[1].1 - w[0].1 <= 51.0),
            "nothing is skipped: {seen:?}"
        );
        assert_eq!(cursor, Some(2));
    }
}
