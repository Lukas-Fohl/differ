//! Presentation helpers for rendering unified diffs.

use crate::git::{DiffLine, LineKind};
use std::ops::Range;

/// A row in the presentation model. Indices refer to the original diff lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub gap: Option<usize>,
}

fn line_row(index: usize, split: bool, kind: LineKind) -> DisplayRow {
    if !split {
        return DisplayRow {
            left: Some(index),
            right: None,
            gap: None,
        };
    }
    match kind {
        LineKind::Context => DisplayRow {
            left: Some(index),
            right: Some(index),
            gap: None,
        },
        LineKind::Added => DisplayRow {
            left: None,
            right: Some(index),
            gap: None,
        },
        LineKind::Removed | LineKind::Note => DisplayRow {
            left: Some(index),
            right: None,
            gap: None,
        },
    }
}

fn note_row(index: usize, split: bool, preceding: Option<LineKind>) -> DisplayRow {
    if !split {
        return DisplayRow {
            left: Some(index),
            right: None,
            gap: None,
        };
    }
    match preceding {
        Some(LineKind::Added) => DisplayRow {
            left: None,
            right: Some(index),
            gap: None,
        },
        Some(LineKind::Context) => DisplayRow {
            left: Some(index),
            right: Some(index),
            gap: None,
        },
        _ => DisplayRow {
            left: Some(index),
            right: None,
            gap: None,
        },
    }
}

/// Build inline or side-by-side rows, optionally collapsing distant context.
pub fn display_rows(lines: &[DiffLine], split: bool, full: bool) -> Vec<DisplayRow> {
    display_rows_revealed(lines, split, full, &[])
}

/// Like [`display_rows`], but lines inside `revealed` (diff-line index ranges)
/// stay visible in Changes mode instead of being collapsed into gaps.
pub fn display_rows_revealed(
    lines: &[DiffLine],
    split: bool,
    full: bool,
    revealed: &[Range<usize>],
) -> Vec<DisplayRow> {
    let mut expanded = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if split && lines[i].kind == LineKind::Removed {
            // Notes belong to the immediately preceding changed line. Keep
            // them attached to their side while pairing deletion/addition runs.
            let mut removed = Vec::new();
            while i < lines.len() && lines[i].kind == LineKind::Removed {
                let line = i;
                i += 1;
                let note = if i < lines.len() && lines[i].kind == LineKind::Note {
                    let note = i;
                    i += 1;
                    Some(note)
                } else {
                    None
                };
                removed.push((line, note));
            }
            let mut added = Vec::new();
            while i < lines.len() && lines[i].kind == LineKind::Added {
                let line = i;
                i += 1;
                let note = if i < lines.len() && lines[i].kind == LineKind::Note {
                    let note = i;
                    i += 1;
                    Some(note)
                } else {
                    None
                };
                added.push((line, note));
            }
            for n in 0..removed.len().max(added.len()) {
                let old = removed.get(n).copied();
                let new = added.get(n).copied();
                expanded.push(DisplayRow {
                    left: old.map(|(line, _)| line),
                    right: new.map(|(line, _)| line),
                    gap: None,
                });
                let old_note = old.and_then(|(_, note)| note);
                let new_note = new.and_then(|(_, note)| note);
                if old_note.is_some() || new_note.is_some() {
                    expanded.push(DisplayRow {
                        left: old_note,
                        right: new_note,
                        gap: None,
                    });
                }
            }
            continue;
        }
        if lines[i].kind == LineKind::Note {
            let preceding = i.checked_sub(1).map(|prev| lines[prev].kind);
            expanded.push(note_row(i, split, preceding));
        } else {
            expanded.push(line_row(i, split, lines[i].kind));
        }
        i += 1;
    }

    if full {
        return expanded;
    }

    // Keep three context lines on either side of every non-context line.
    let mut keep = vec![false; lines.len()];
    for (index, line) in lines.iter().enumerate() {
        if line.kind != LineKind::Context {
            keep[index] = true;
            let mut before = index;
            for _ in 0..3 {
                if before == 0 || lines[before - 1].kind != LineKind::Context {
                    break;
                }
                before -= 1;
                keep[before] = true;
            }
            let mut after = index + 1;
            for _ in 0..3 {
                if after >= lines.len() || lines[after].kind != LineKind::Context {
                    break;
                }
                keep[after] = true;
                after += 1;
            }
        }
    }
    for range in revealed {
        let end = range.end.min(lines.len());
        for kept in keep.iter_mut().take(end).skip(range.start) {
            *kept = true;
        }
    }
    let mut rows = Vec::new();
    let mut k = 0;
    while k < expanded.len() {
        let row = expanded[k];
        let idx = row.left.or(row.right);
        if idx.is_some_and(|n| keep[n]) {
            rows.push(row);
            k += 1;
        } else {
            let start = k;
            while k < expanded.len() {
                let idx = expanded[k].left.or(expanded[k].right);
                if idx.is_some_and(|n| keep[n]) {
                    break;
                }
                k += 1;
            }
            let count = k - start;
            if count > 0 {
                rows.push(DisplayRow {
                    left: None,
                    right: None,
                    gap: Some(count),
                });
            }
        }
    }
    rows
}

/// Diff-line indices hidden by the gap row at `index`. Rows bordering a gap
/// are always context (or notes), so their indices delimit the hidden lines.
pub fn gap_lines(rows: &[DisplayRow], index: usize, line_count: usize) -> Range<usize> {
    let bound = |row: &DisplayRow| row.left.or(row.right);
    let start = index
        .checked_sub(1)
        .and_then(|prev| bound(&rows[prev]))
        .map_or(0, |line| line + 1);
    let end = rows
        .get(index + 1)
        .and_then(bound)
        .unwrap_or(line_count)
        .max(start);
    start..end
}

/// Add `range` to a sorted, non-overlapping list of revealed ranges.
pub fn reveal(revealed: &mut Vec<Range<usize>>, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    revealed.push(range);
    revealed.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(revealed.len());
    for range in revealed.drain(..) {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    *revealed = merged;
}

/// Indices of old-side lines that look like function or section headers,
/// using Git's default `funcname` rule: the line starts with a letter, `_` or `$`.
pub fn function_lines(lines: &[DiffLine]) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| matches!(line.kind, LineKind::Context | LineKind::Removed))
        .filter(|(_, line)| {
            line.text
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        })
        .map(|(index, _)| index)
        .collect()
}

/// The nearest function header before diff line `before`, like the context
/// Git prints after `@@` in a hunk header. `functions` comes from [`function_lines`].
pub fn function_context<'a>(
    lines: &'a [DiffLine],
    functions: &[usize],
    before: usize,
) -> Option<&'a str> {
    let position = functions.partition_point(|&line| line < before);
    let line = functions.get(position.checked_sub(1)?)?;
    let text = lines[*line].text.trim_end();
    Some(match text.char_indices().nth(80) {
        Some((end, _)) => &text[..end],
        None => text,
    })
}

/// Displayed width of a line in characters, with tabs expanded to four spaces.
pub fn display_width(text: &str) -> usize {
    text.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// The bytes of `text` that show in `count` columns from column `first` on
/// (see [`display_width`]), and the column they start at.
pub fn columns(text: &str, first: usize, count: usize) -> (Range<usize>, usize) {
    let (mut column, mut start) = (0, None);
    for (byte, c) in text.char_indices() {
        if start.is_none() && column >= first {
            start = Some((byte, column));
        }
        if column >= first + count {
            let (from, at) = start.unwrap_or((byte, column));
            return (from..byte, at);
        }
        column += if c == '\t' { 4 } else { 1 };
    }
    let (from, at) = start.unwrap_or((text.len(), column));
    (from..text.len(), at)
}

/// Number of visual lines a row of `width` characters needs when wrapped.
pub fn visual_lines(width: usize, chars_per_line: usize) -> usize {
    width.div_ceil(chars_per_line.max(1)).max(1)
}

/// Cumulative visual-line offsets for wrapped rows: `offsets[i]` is the first
/// visual line of row `i`, and the last entry is the total line count.
/// `widths` holds [`display_width`] for every diff line.
pub fn wrapped_offsets(rows: &[DisplayRow], widths: &[usize], chars_per_line: usize) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(rows.len() + 1);
    let mut total = 0;
    offsets.push(0);
    for row in rows {
        let lines = if row.gap.is_some() {
            1
        } else {
            [row.left, row.right]
                .into_iter()
                .flatten()
                .map(|index| visual_lines(widths[index], chars_per_line))
                .max()
                .unwrap_or(1)
        };
        total += lines;
        offsets.push(total);
    }
    offsets
}

/// Widest displayed line, in characters, among the lines shown by `rows`
/// (gap rows excluded). `widths` are [`display_width`]s per diff line.
pub fn max_row_width(rows: &[DisplayRow], widths: &[usize]) -> usize {
    rows.iter()
        .flat_map(|row| [row.left, row.right])
        .flatten()
        .filter_map(|index| widths.get(index).copied())
        .max()
        .unwrap_or(0)
}

/// Decimal digits needed for the largest old or new line number in `lines`.
pub fn line_number_digits(lines: &[DiffLine]) -> usize {
    let largest = lines
        .iter()
        .flat_map(|line| [line.old, line.new])
        .flatten()
        .max()
        .unwrap_or(0);
    largest.max(1).ilog10() as usize + 1
}

/// Reconstruct one side of a diff, including its final newline when present.
pub fn file_text(lines: &[DiffLine], new: bool) -> String {
    let mut out = String::new();
    let mut missing_newline = false;
    let mut previous_was_present = false;
    for line in lines {
        if line.kind == LineKind::Note {
            // The marker applies to the immediately preceding side's line.
            if previous_was_present {
                missing_newline = true;
            }
            previous_was_present = false;
            continue;
        }
        let present = if new {
            line.kind != LineKind::Removed
        } else {
            line.kind != LineKind::Added
        };
        if present {
            out.push_str(&line.text);
            out.push('\n');
            missing_newline = false;
        }
        previous_was_present = present;
    }
    if missing_newline {
        out.pop();
    }
    out
}

/// Fold each Unicode character consistently for literal picker filtering.
pub fn fold_filter_text(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Match a pre-folded query against any displayed field, without regex syntax.
pub fn filter_matches(folded_query: &str, fields: &[&str]) -> bool {
    folded_query.is_empty()
        || fields
            .iter()
            .any(|field| fold_filter_text(field).contains(folded_query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: LineKind, text: &str) -> DiffLine {
        DiffLine {
            old: None,
            new: None,
            text: text.into(),
            kind,
        }
    }

    #[test]
    fn picker_filters_are_literal_case_insensitive_and_unicode_aware() {
        for (query, fields, expected) in [
            ("", vec!["main"], true),
            ("FEATURE/", vec!["feature/nested"], true),
            ("ÉTÉ", vec!["fix/été"], true),
            ("ΟΣ", vec!["fix/ΟΣ"], true),
            (".*", vec!["fix/anything"], false),
            (".*", vec!["Fix .* handling"], true),
            ("missing", vec!["main"], false),
            (
                "ABCDEF12",
                vec!["abcdef123456789", "abcdef1", "Fix bug"],
                true,
            ),
            (
                "ABCDEF1",
                vec!["abcdef123456789", "abcdef1", "Fix bug"],
                true,
            ),
            (
                "FIX BUG",
                vec!["abcdef123456789", "abcdef1", "Fix bug"],
                true,
            ),
        ] {
            assert_eq!(
                filter_matches(&fold_filter_text(query), &fields),
                expected,
                "{query}"
            );
        }
    }

    #[test]
    fn split_pairs_change_runs_and_keeps_context_aligned() {
        let lines = [
            line(LineKind::Context, "same"),
            line(LineKind::Removed, "old1"),
            line(LineKind::Removed, "old2"),
            line(LineKind::Added, "new"),
            line(LineKind::Context, "tail"),
        ];
        assert_eq!(
            display_rows(&lines, true, true),
            vec![
                DisplayRow {
                    left: Some(0),
                    right: Some(0),
                    gap: None
                },
                DisplayRow {
                    left: Some(1),
                    right: Some(3),
                    gap: None
                },
                DisplayRow {
                    left: Some(2),
                    right: None,
                    gap: None
                },
                DisplayRow {
                    left: Some(4),
                    right: Some(4),
                    gap: None
                },
            ]
        );
    }

    #[test]
    fn columns_cut_long_lines_at_tabs_and_wide_characters() {
        assert_eq!(columns("abcdef", 2, 3), (2..5, 2));
        assert_eq!(columns("abc", 0, 10), (0..3, 0));
        assert_eq!(columns("abc", 9, 10), (3..3, 3));
        // The tab spans columns 1 to 4, so the next character is column 5.
        assert_eq!(columns("a\tbé c", 3, 2), (2..2, 5));
        assert_eq!(columns("a\tbé c", 5, 2), (2..5, 5));
    }

    #[test]
    fn changes_mode_collapses_long_context_with_count() {
        let lines = [
            line(LineKind::Context, "a"),
            line(LineKind::Context, "b"),
            line(LineKind::Context, "c"),
            line(LineKind::Context, "d"),
            line(LineKind::Context, "e"),
            line(LineKind::Removed, "gone"),
            line(LineKind::Context, "f"),
            line(LineKind::Context, "g"),
            line(LineKind::Context, "h"),
            line(LineKind::Context, "i"),
        ];
        let rows = display_rows(&lines, false, false);
        assert_eq!(rows.first().unwrap().gap, Some(2));
        assert_eq!(rows.last().unwrap().gap, Some(1));
        assert!(rows.iter().any(|r| r.left == Some(2)));
        assert!(rows.iter().any(|r| r.left == Some(5)));
    }

    #[test]
    fn file_text_reconstructs_each_side_and_missing_final_newline() {
        let lines = [
            line(LineKind::Context, "first"),
            line(LineKind::Removed, "old"),
            line(LineKind::Added, "new"),
            line(LineKind::Note, "\\ No newline at end of file"),
        ];
        assert_eq!(file_text(&lines, false), "first\nold\n");
        assert_eq!(file_text(&lines, true), "first\nnew");
    }

    #[test]
    fn split_keeps_missing_newline_notes_on_their_respective_sides() {
        let lines = [
            line(LineKind::Removed, "old"),
            line(LineKind::Note, "no newline"),
            line(LineKind::Added, "new"),
            line(LineKind::Note, "no newline"),
        ];
        assert_eq!(
            display_rows(&lines, true, true),
            vec![
                DisplayRow {
                    left: Some(0),
                    right: Some(2),
                    gap: None
                },
                DisplayRow {
                    left: Some(1),
                    right: Some(3),
                    gap: None
                },
            ]
        );
        assert_eq!(file_text(&lines, false), "old");
        assert_eq!(file_text(&lines, true), "new");
    }

    #[test]
    fn standalone_split_notes_follow_the_preceding_line_side() {
        let added = [
            line(LineKind::Added, "new"),
            line(LineKind::Note, "no newline"),
        ];
        assert_eq!(
            display_rows(&added, true, true)[1],
            DisplayRow {
                left: None,
                right: Some(1),
                gap: None
            }
        );

        let context = [
            line(LineKind::Context, "same"),
            line(LineKind::Note, "no newline"),
        ];
        assert_eq!(
            display_rows(&context, true, true)[1],
            DisplayRow {
                left: Some(1),
                right: Some(1),
                gap: None
            }
        );
    }

    #[test]
    fn revealing_gap_lines_expands_fully_or_partially() {
        let mut lines = vec![line(LineKind::Context, "ctx"); 30];
        lines[0] = line(LineKind::Added, "first");
        lines[29] = line(LineKind::Removed, "last");
        for split in [false, true] {
            let rows = display_rows(&lines, split, false);
            let gap = rows.iter().position(|r| r.gap.is_some()).unwrap();
            assert_eq!(rows[gap].gap, Some(22));
            assert_eq!(gap_lines(&rows, gap, lines.len()), 4..26);

            let mut revealed = Vec::new();
            reveal(&mut revealed, 4..9);
            reveal(&mut revealed, 21..26);
            let partial = display_rows_revealed(&lines, split, false, &revealed);
            assert_eq!(partial.len(), rows.len() + 10);
            assert_eq!(partial[gap + 5].gap, Some(12));
            assert_eq!(gap_lines(&partial, gap + 5, lines.len()), 9..21);

            reveal(&mut revealed, 9..21);
            assert_eq!(revealed, vec![4..26]);
            assert_eq!(
                display_rows_revealed(&lines, split, false, &revealed),
                display_rows(&lines, split, true)
            );
        }
    }

    #[test]
    fn leading_and_trailing_gaps_cover_file_edges() {
        let mut lines = vec![line(LineKind::Context, "ctx"); 12];
        lines[6] = line(LineKind::Added, "middle");
        let rows = display_rows(&lines, false, false);
        assert_eq!(gap_lines(&rows, 0, lines.len()), 0..3);
        let last = rows.len() - 1;
        assert_eq!(gap_lines(&rows, last, lines.len()), 10..12);
    }

    #[test]
    fn function_context_uses_the_nearest_preceding_header() {
        let lines = [
            line(LineKind::Context, "fn alpha() {"),
            line(LineKind::Context, "    body"),
            line(LineKind::Removed, "_beta:"),
            line(LineKind::Added, "added_header"),
            line(LineKind::Context, "    tail   "),
            line(LineKind::Context, "}"),
        ];
        let functions = function_lines(&lines);
        assert_eq!(functions, vec![0, 2]);
        assert_eq!(function_context(&lines, &functions, 0), None);
        assert_eq!(
            function_context(&lines, &functions, 2),
            Some("fn alpha() {")
        );
        assert_eq!(function_context(&lines, &functions, 5), Some("_beta:"));
    }

    #[test]
    fn row_width_and_digits_follow_the_shown_lines() {
        let rows = [
            DisplayRow {
                left: Some(0),
                right: Some(2),
                gap: None,
            },
            DisplayRow {
                left: None,
                right: None,
                gap: Some(500),
            },
        ];
        assert_eq!(max_row_width(&rows, &[3, 900, 7]), 7);
        assert_eq!(max_row_width(&rows[1..], &[3, 900, 7]), 0);
        assert_eq!(max_row_width(&[], &[]), 0);

        let numbered = |old: Option<usize>, new: Option<usize>| DiffLine {
            old,
            new,
            ..line(LineKind::Context, "")
        };
        assert_eq!(line_number_digits(&[]), 1);
        assert_eq!(line_number_digits(&[numbered(Some(9), Some(9))]), 1);
        assert_eq!(line_number_digits(&[numbered(Some(10), None)]), 2);
        assert_eq!(
            line_number_digits(&[numbered(Some(99), None), numbered(None, Some(1000))]),
            4
        );
    }

    #[test]
    fn wrapped_offsets_use_the_taller_side() {
        assert_eq!(display_width("\tab"), 6);
        assert_eq!(visual_lines(0, 10), 1);
        assert_eq!(visual_lines(10, 10), 1);
        assert_eq!(visual_lines(11, 10), 2);
        let rows = [
            DisplayRow {
                left: Some(0),
                right: Some(1),
                gap: None,
            },
            DisplayRow {
                left: None,
                right: None,
                gap: Some(40),
            },
            DisplayRow {
                left: Some(2),
                right: None,
                gap: None,
            },
        ];
        assert_eq!(wrapped_offsets(&rows, &[5, 25, 30], 10), vec![0, 3, 4, 7]);
    }

    #[test]
    fn changes_mode_keeps_separate_large_unchanged_gaps() {
        let mut lines = vec![line(LineKind::Context, "before"); 20];
        lines[5] = line(LineKind::Added, "one");
        lines[15] = line(LineKind::Removed, "two");
        let rows = display_rows(&lines, false, false);
        assert_eq!(
            rows.iter().filter_map(|r| r.gap).collect::<Vec<_>>(),
            vec![2, 3, 1]
        );
        assert!(rows.iter().any(|r| r.left == Some(5)));
        assert!(rows.iter().any(|r| r.left == Some(15)));
    }
}
