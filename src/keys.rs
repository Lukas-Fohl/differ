//! Pure helpers of keyboard navigation: file order, change blocks and jumps.
//! The keys themselves are handled in [`crate::vim`].

use super::{FileKey, file_key};
use differ::{
    git::{Comparison, FileDiff, LineKind},
    patch,
    view::DisplayRow,
};
use eframe::egui;
use std::{cmp::Ordering, path::Path};

/// Rows of context kept above a change block after jumping to it.
const CHANGE_CONTEXT_ROWS: usize = 2;

/// Order two paths the way the sidebar tree renders them: at each level,
/// directories (sorted by name) come before files. Files in the same directory
/// compare equal so a stable sort keeps their comparison order.
pub fn sidebar_cmp(a: &Path, b: &Path) -> Ordering {
    let a: Vec<_> = a.components().map(|c| c.as_os_str()).collect();
    let b: Vec<_> = b.components().map(|c| c.as_os_str()).collect();
    let mut i = 0;
    loop {
        match (i + 1 < a.len(), i + 1 < b.len()) {
            (true, true) => match a[i].cmp(b[i]) {
                Ordering::Equal => i += 1,
                other => return other,
            },
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (false, false) => return Ordering::Equal,
        }
    }
}

/// File indices in sidebar visual order: the Staged section, then the
/// Unstaged section in working-tree mode. Collapse state is ignored.
pub fn file_order(c: &Comparison) -> Vec<usize> {
    let sections: &[bool] = if c.working_tree {
        &[true, false]
    } else {
        &[false]
    };
    let mut order = Vec::with_capacity(c.files.len());
    for &staged in sections {
        let mut section: Vec<usize> = (0..c.files.len())
            .filter(|&i| c.files[i].staged == staged)
            .collect();
        section.sort_by(|&a, &b| sidebar_cmp(&c.files[a].path, &c.files[b].path));
        order.extend(section);
    }
    order
}

/// First file of `order` in the section other than the selected file's
/// (working tree only).
pub fn other_section_first(
    c: &Comparison,
    order: &[usize],
    current: Option<usize>,
) -> Option<usize> {
    if !c.working_tree {
        return None;
    }
    let staged = current
        .and_then(|i| c.files.get(i))
        .is_some_and(|f| f.staged);
    order.iter().copied().find(|&i| c.files[i].staged != staged)
}

/// After toggling `toggled`, the file to select next: the nearest remaining
/// file below `selected` in the same section of `order` (the files listed, top
/// to bottom), else the nearest one above.
pub fn advance_target(
    c: &Comparison,
    order: &[usize],
    selected: usize,
    toggled: &[usize],
) -> Option<FileKey> {
    if !toggled.contains(&selected) {
        return None;
    }
    let staged = c.files.get(selected)?.staged;
    let position = order.iter().position(|&i| i == selected)?;
    let remains = |i: &&usize| c.files[**i].staged == staged && !toggled.contains(i);
    order[position + 1..]
        .iter()
        .find(remains)
        .or_else(|| order[..position].iter().rev().find(remains))
        .map(|&i| file_key(&c.files[i]))
}

/// Start rows of each change block: a maximal run of display rows containing
/// added or removed lines. Note-only rows (e.g. "No newline") do not split runs.
pub fn change_block_starts(rows: &[DisplayRow], diff: &FileDiff) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut in_block = false;
    for (index, row) in rows.iter().enumerate() {
        let kinds: Vec<_> = [row.left, row.right]
            .into_iter()
            .flatten()
            .filter_map(|i| diff.rows.get(i).map(|line| line.kind))
            .collect();
        let changed = kinds
            .iter()
            .any(|k| matches!(k, LineKind::Added | LineKind::Removed));
        let note_only =
            row.gap.is_none() && !kinds.is_empty() && kinds.iter().all(|k| *k == LineKind::Note);
        if note_only {
            continue;
        }
        if changed && !in_block {
            starts.push(index);
        }
        in_block = changed;
    }
    starts
}

/// Whether a display row shows an added or removed line; `None` for rows
/// holding only "No newline" notes, which belong to the block around them.
fn row_changed(row: &DisplayRow, diff: &FileDiff) -> Option<bool> {
    let mut kinds = [row.left, row.right]
        .into_iter()
        .flatten()
        .filter_map(|i| diff.rows.get(i).map(|line| line.kind))
        .peekable();
    if row.gap.is_none() && kinds.peek().is_some() {
        let mut note_only = true;
        for kind in kinds {
            match kind {
                LineKind::Added | LineKind::Removed => return Some(true),
                LineKind::Note => {}
                LineKind::Context => note_only = false,
            }
        }
        if note_only {
            return None;
        }
    }
    Some(false)
}

/// Start row of the change block (see [`change_block_starts`]) containing
/// display row `row`, if it is in one.
pub fn block_start_of(rows: &[DisplayRow], diff: &FileDiff, row: usize) -> Option<usize> {
    if row_changed(rows.get(row)?, diff) == Some(false) {
        return None;
    }
    let mut start = None;
    for index in (0..=row).rev() {
        match row_changed(&rows[index], diff) {
            Some(true) => start = Some(index),
            Some(false) => break,
            None => {}
        }
    }
    start
}

/// Diff lines of the change block starting at display row `start`.
pub fn block_lines(
    rows: &[DisplayRow],
    diff: &FileDiff,
    start: usize,
) -> Option<std::ops::Range<usize>> {
    let row = rows.get(start)?;
    let line = [row.left, row.right].into_iter().flatten().find(|&i| {
        diff.rows
            .get(i)
            .is_some_and(|line| matches!(line.kind, LineKind::Added | LineKind::Removed))
    })?;
    patch::change_block_at(&diff.rows, line)
}

/// The change block to act on without a cursor, by start row: the block cut
/// off at row `top`, else the first one starting in view (up to `bottom`).
pub fn current_block(
    rows: &[DisplayRow],
    diff: &FileDiff,
    top: usize,
    bottom: usize,
) -> Option<usize> {
    let bottom = bottom.min(rows.len().checked_sub(1)?);
    let is_start = |row: usize| block_start_of(rows, diff, row) == Some(row);
    block_start_of(rows, diff, top).or_else(|| (top..=bottom).find(|&row| is_start(row)))
}

/// The change block to jump to and the scroll offset that shows it.
///
/// `cursor` is the row to start from; without one, it is the top of the view.
pub fn change_jump(
    starts: &[usize],
    cursor: Option<usize>,
    offset: f32,
    pitch: f32,
    forward: bool,
) -> Option<(usize, f32)> {
    if !(pitch.is_finite() && pitch > 0.0 && offset.is_finite()) {
        return None;
    }
    let offset = offset.max(0.0);
    let top = (offset / pitch).round() as usize;
    let anchor = match cursor {
        Some(cursor) => Some(cursor),
        _ if offset < pitch / 2.0 => None,
        _ => Some(top + CHANGE_CONTEXT_ROWS),
    };
    let target = if forward {
        starts
            .iter()
            .copied()
            .find(|&s| anchor.is_none_or(|a| s > a))
    } else {
        let anchor = anchor?;
        starts.iter().rev().copied().find(|&s| s < anchor)
    }?;
    Some((
        target,
        target.saturating_sub(CHANGE_CONTEXT_ROWS) as f32 * pitch,
    ))
}

/// Reveal the selected sidebar row when the sidebar is drawn this frame.
pub fn reveal_this_frame(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(reveal_id(), pass));
    ctx.request_repaint();
}

fn reveal_id() -> egui::Id {
    egui::Id::new("differ-keys-reveal-selected")
}

/// Scroll the selected sidebar row into view if keyboard navigation moved the
/// selection this frame.
pub fn reveal_if_requested(response: &egui::Response, selected: bool) {
    if !selected {
        return;
    }
    let ctx = &response.ctx;
    let pass = ctx.cumulative_pass_nr();
    let requested = ctx.data_mut(|d| d.get_temp::<u64>(reveal_id())) == Some(pass);
    if requested {
        ctx.data_mut(|d| d.remove::<u64>(reveal_id()));
        response.scroll_to_me(None);
    }
}

/// Reveal the selected sidebar row when the sidebar is next drawn, for
/// selections made after it was drawn this frame.
pub fn reveal_next_frame(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr() + 1;
    ctx.data_mut(|d| d.insert_temp(reveal_id(), pass));
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;
    use differ::{
        git::{ChangedFile, DiffLine},
        view,
    };

    fn file(path: &str, staged: bool) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            old_path: path.into(),
            status: "M".into(),
            untracked: false,
            staged,
            stat: None,
        }
    }

    fn comparison(working_tree: bool, files: Vec<ChangedFile>) -> Comparison {
        Comparison {
            repo: "/differ-keys-test".into(),
            old: "a".into(),
            new: "b".into(),
            label: "test".into(),
            working_tree,
            files,
        }
    }

    fn line(kind: LineKind) -> DiffLine {
        DiffLine {
            old: None,
            new: None,
            text: String::new(),
            kind,
        }
    }

    #[test]
    fn file_order_matches_tree_directories_first_then_files() {
        let c = comparison(
            false,
            vec![
                file("z.txt", false),
                file("src/main.rs", false),
                file("a.txt", false),
                file("src/a/deep.rs", false),
                file("docs/readme.md", false),
                file("src/lib.rs", false),
            ],
        );
        // docs/, src/ (a/ then its files), then root files in comparison order.
        assert_eq!(file_order(&c), vec![4, 3, 1, 5, 0, 2]);
    }

    #[test]
    fn file_order_puts_staged_section_first_in_working_tree() {
        let c = comparison(
            true,
            vec![
                file("b", false),
                file("a", true),
                file("dir/c", false),
                file("b", true),
            ],
        );
        assert_eq!(file_order(&c), vec![1, 3, 2, 0]);
    }

    #[test]
    fn tab_jumps_to_the_other_section() {
        let c = comparison(
            true,
            vec![file("u2", false), file("s", true), file("u1", false)],
        );
        assert_eq!(other_section_first(&c, &file_order(&c), Some(1)), Some(0));
        assert_eq!(other_section_first(&c, &file_order(&c), Some(2)), Some(1));
        let only_unstaged = comparison(true, vec![file("u", false)]);
        assert_eq!(other_section_first(&only_unstaged, &[0], Some(0)), None);
        assert_eq!(
            other_section_first(&comparison(false, vec![file("x", false)]), &[0], Some(0)),
            None
        );
    }

    #[test]
    fn advance_picks_next_file_below_in_same_section() {
        let c = comparison(
            true,
            vec![
                file("a", false),
                file("b", false),
                file("c", false),
                file("s", true),
            ],
        );
        assert_eq!(
            advance_target(&c, &file_order(&c), 1, &[1]),
            Some(("c".into(), false))
        );
        assert_eq!(
            advance_target(&c, &file_order(&c), 2, &[2]),
            Some(("b".into(), false))
        );
        assert_eq!(advance_target(&c, &file_order(&c), 0, &[0, 1, 2]), None);
        assert_eq!(advance_target(&c, &file_order(&c), 3, &[3]), None);
        assert_eq!(advance_target(&c, &file_order(&c), 0, &[1]), None);
    }

    #[test]
    fn change_blocks_are_maximal_runs_in_each_layout() {
        use LineKind::*;
        let lines: Vec<_> = [
            Context, Removed, Note, Added, Context, Context, Added, Context,
        ]
        .into_iter()
        .map(line)
        .collect();
        let diff = FileDiff {
            rows: lines.clone(),
            summary: None,
        };
        let inline = view::display_rows(&lines, false, true);
        assert_eq!(change_block_starts(&inline, &diff), vec![1, 6]);
        let split = view::display_rows(&lines, true, true);
        let starts = change_block_starts(&split, &diff);
        assert_eq!(starts.len(), 2);
        assert_eq!(split[starts[0]].left, Some(1));
        assert_eq!(split[starts[1]].right, Some(6));
        assert!(change_block_starts(&[], &diff).is_empty());
    }

    #[test]
    fn current_block_prefers_the_block_at_the_top_of_the_view() {
        use LineKind::*;
        let lines: Vec<_> = [
            Context, Removed, Note, Added, Context, Context, Added, Added, Context, Context,
        ]
        .into_iter()
        .map(line)
        .collect();
        let diff = FileDiff {
            rows: lines.clone(),
            summary: None,
        };
        let rows = view::display_rows(&lines, false, true);
        assert_eq!(block_start_of(&rows, &diff, 2), Some(1));
        assert_eq!(block_start_of(&rows, &diff, 7), Some(6));
        assert_eq!(block_start_of(&rows, &diff, 4), None);
        assert_eq!(block_lines(&rows, &diff, 1), Some(1..4));
        assert_eq!(block_lines(&rows, &diff, 6), Some(6..8));
        assert_eq!(block_lines(&rows, &diff, 4), None);
        assert_eq!(current_block(&rows, &diff, 0, 9), Some(1));
        // A block cut off at the top counts; otherwise the first one in view.
        assert_eq!(current_block(&rows, &diff, 7, 9), Some(6));
        assert_eq!(current_block(&rows, &diff, 4, 9), Some(6));
        assert_eq!(current_block(&rows, &diff, 8, 9), None);
        let split = view::display_rows(&lines, true, true);
        let start = current_block(&split, &diff, 0, split.len()).unwrap();
        assert_eq!(block_lines(&split, &diff, start), Some(1..4));
    }

    #[test]
    fn change_jump_steps_through_blocks_and_stops_at_ends() {
        let starts = [1, 10, 40];
        let pitch = 10.0;
        // At the top, the first block is next even if already visible.
        assert_eq!(change_jump(&starts, None, 0.0, pitch, true), Some((1, 0.0)));
        assert_eq!(change_jump(&starts, None, 0.0, pitch, false), None);
        // The visible cursor is the reference, even when the offset did not move.
        assert_eq!(
            change_jump(&starts, Some(1), 0.0, pitch, true),
            Some((10, 80.0))
        );
        assert_eq!(
            change_jump(&starts, Some(10), 80.0, pitch, true),
            Some((40, 380.0))
        );
        assert_eq!(change_jump(&starts, Some(40), 380.0, pitch, true), None);
        assert_eq!(
            change_jump(&starts, Some(40), 380.0, pitch, false),
            Some((10, 80.0))
        );
        // Without a cursor, the top row is used.
        assert_eq!(
            change_jump(&starts, None, 200.0, pitch, true),
            Some((40, 380.0))
        );
        assert_eq!(
            change_jump(&starts, None, 200.0, pitch, false),
            Some((10, 80.0))
        );
        assert_eq!(change_jump(&starts, None, 0.0, 0.0, true), None);
    }
}
