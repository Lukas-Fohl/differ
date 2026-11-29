//! Patch text and change statistics reconstructed from loaded diff lines.

use crate::git::{ChangedFile, DiffLine, LineKind};
use std::ops::Range;

fn is_change(line: &DiffLine) -> bool {
    matches!(line.kind, LineKind::Added | LineKind::Removed)
}

/// Count added and removed lines.
pub fn change_counts(lines: &[DiffLine]) -> (usize, usize) {
    lines
        .iter()
        .fold((0, 0), |(added, removed), line| match line.kind {
            LineKind::Added => (added + 1, removed),
            LineKind::Removed => (added, removed + 1),
            _ => (added, removed),
        })
}

/// Group changed lines into hunks with `context` surrounding lines, merging
/// hunks whose context would touch, as `git diff` does.
pub fn hunks(lines: &[DiffLine], context: usize) -> Vec<Range<usize>> {
    let mut hunks: Vec<Range<usize>> = Vec::new();
    for (index, _) in lines.iter().enumerate().filter(|(_, line)| is_change(line)) {
        let start = index.saturating_sub(context);
        let mut end = (index + 1 + context).min(lines.len());
        if lines
            .get(end)
            .is_some_and(|line| line.kind == LineKind::Note)
        {
            end += 1;
        }
        match hunks.last_mut() {
            Some(last) if start <= last.end => last.end = last.end.max(end),
            _ => hunks.push(start..end),
        }
    }
    hunks
}

/// The hunk containing `line`, else the next one after it, else the last.
pub fn hunk_at(hunks: &[Range<usize>], line: usize) -> Option<Range<usize>> {
    hunks
        .iter()
        .find(|hunk| hunk.end > line)
        .or(hunks.last())
        .cloned()
}

/// Unified-diff text for one hunk, starting with its `@@` header.
pub fn hunk_text(lines: &[DiffLine], range: Range<usize>) -> String {
    let slice = &lines[range.clone()];
    let old_count = slice
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Context | LineKind::Removed))
        .count();
    let new_count = slice
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Context | LineKind::Added))
        .count();
    let start = |count: usize, side: fn(&DiffLine) -> Option<usize>| {
        if count > 0 {
            slice.iter().find_map(side).unwrap_or(1)
        } else {
            // Empty ranges name the line before them.
            lines[..range.start]
                .iter()
                .rev()
                .find_map(side)
                .unwrap_or(0)
        }
    };
    let mut out = format!(
        "@@ -{},{old_count} +{},{new_count} @@\n",
        start(old_count, |l| l.old),
        start(new_count, |l| l.new)
    );
    for line in slice {
        let prefix = match line.kind {
            LineKind::Context => " ",
            LineKind::Added => "+",
            LineKind::Removed => "-",
            LineKind::Note => "",
        };
        out.push_str(prefix);
        out.push_str(&line.text);
        out.push('\n');
    }
    out
}

/// `diff --git` style file header for a reconstructed patch.
pub fn file_header(file: &ChangedFile) -> String {
    let old = file.old_path.to_string_lossy();
    let new = file.path.to_string_lossy();
    let added = file.untracked || file.status.starts_with('A');
    let deleted = file.status.starts_with('D');
    format!(
        "diff --git a/{old} b/{new}\n--- {}\n+++ {}\n",
        if added {
            "/dev/null".into()
        } else {
            format!("a/{old}")
        },
        if deleted {
            "/dev/null".into()
        } else {
            format!("b/{new}")
        },
    )
}

/// A complete single-hunk patch for `file`.
pub fn hunk_patch(file: &ChangedFile, lines: &[DiffLine], range: Range<usize>) -> String {
    file_header(file) + &hunk_text(lines, range)
}

/// Change blocks: maximal runs of added, removed and note lines that contain
/// at least one added or removed line. These are the units of hunk staging.
pub fn change_blocks(lines: &[DiffLine]) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].kind == LineKind::Context {
            index += 1;
            continue;
        }
        let start = index;
        while index < lines.len() && lines[index].kind != LineKind::Context {
            index += 1;
        }
        if lines[start..index].iter().any(is_change) {
            blocks.push(start..index);
        }
    }
    blocks
}

/// The change block containing diff line `line`, if it is in one.
pub fn change_block_at(lines: &[DiffLine], line: usize) -> Option<Range<usize>> {
    lines.get(line).filter(|l| l.kind != LineKind::Context)?;
    let start = lines[..line]
        .iter()
        .rposition(|l| l.kind == LineKind::Context)
        .map_or(0, |i| i + 1);
    let end = lines[line..]
        .iter()
        .position(|l| l.kind == LineKind::Context)
        .map_or(lines.len(), |i| line + i);
    lines[start..end]
        .iter()
        .any(is_change)
        .then_some(start..end)
}

/// One hunk, with `@@` header, that applies only the changes in `block` of a
/// diff that has whole-file context (every line of both sides is present).
///
/// Changes outside `block` are not part of the patch, so they must be shown
/// as the side the patch applies to has them. With `reverse` false the patch
/// is for `git apply` onto the old side: removed lines outside the block are
/// context and added ones are left out. With `reverse` true it is for
/// `git apply --reverse` onto the new side: added lines outside the block are
/// context and removed ones are left out. Up to `context` lines that exist on
/// that side surround the block, fewer only at the start or end of the file,
/// so Git's beginning/end anchoring stays correct.
pub fn block_hunk(
    lines: &[DiffLine],
    block: Range<usize>,
    reverse: bool,
    context: usize,
) -> String {
    // The marker a line gets in the patch, or None when it is left out.
    let marker = |i: usize| -> Option<char> {
        let inside = block.contains(&i);
        match lines[i].kind {
            LineKind::Context => Some(' '),
            LineKind::Added if inside => Some('+'),
            LineKind::Removed if inside => Some('-'),
            LineKind::Added => reverse.then_some(' '),
            LineKind::Removed => (!reverse).then_some(' '),
            LineKind::Note => None,
        }
    };
    let counts = |i: usize| lines[i].kind != LineKind::Note && marker(i) == Some(' ');
    let (mut low, mut found) = (block.start, 0);
    while low > 0 && found < context {
        low -= 1;
        found += usize::from(counts(low));
    }
    let (mut high, mut found) = (block.end, 0);
    while high < lines.len() && found < context {
        found += usize::from(counts(high));
        high += 1;
    }
    while lines.get(high).is_some_and(|l| l.kind == LineKind::Note) {
        high += 1;
    }
    let mut body = String::new();
    let (mut old_count, mut new_count) = (0usize, 0usize);
    let mut base_start = None;
    let mut previous_kept = false;
    for (i, line) in lines.iter().enumerate().take(high).skip(low) {
        if line.kind == LineKind::Note {
            // A note belongs to the line before it.
            if previous_kept {
                body.push_str(&line.text);
                body.push('\n');
            }
            continue;
        }
        let Some(mark) = marker(i) else {
            previous_kept = false;
            continue;
        };
        previous_kept = true;
        old_count += usize::from(mark != '+');
        new_count += usize::from(mark != '-');
        let on_base = if reverse { mark != '-' } else { mark != '+' };
        if on_base && base_start.is_none() {
            base_start = if reverse { line.new } else { line.old };
        }
        body.push(mark);
        body.push_str(&line.text);
        body.push('\n');
    }
    let base_count = if reverse { new_count } else { old_count };
    let other_count = if reverse { old_count } else { new_count };
    // An empty range names the line before it.
    let base_start = base_start.unwrap_or_else(|| {
        lines[..block.start]
            .iter()
            .rev()
            .find_map(|l| if reverse { l.new } else { l.old })
            .unwrap_or(0)
    });
    let other_start = match (base_count, other_count) {
        (0, _) => base_start + 1,
        (_, 0) => base_start.saturating_sub(1),
        _ => base_start,
    };
    let (old_start, new_start) = if reverse {
        (other_start, base_start)
    } else {
        (base_start, other_start)
    };
    format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n{body}")
}

/// New-side line number of the first change, for opening an editor there.
pub fn first_changed_line(lines: &[DiffLine]) -> Option<usize> {
    let index = lines.iter().position(is_change)?;
    lines[index..]
        .iter()
        .find_map(|line| line.new)
        .or_else(|| lines[..index].iter().rev().find_map(|line| line.new))
        .or(Some(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(spec: &str) -> Vec<DiffLine> {
        let (mut old, mut new) = (1, 1);
        spec.chars()
            .enumerate()
            .map(|(i, kind)| {
                let kind = match kind {
                    '+' => LineKind::Added,
                    '-' => LineKind::Removed,
                    '\\' => LineKind::Note,
                    _ => LineKind::Context,
                };
                let line = DiffLine {
                    old: matches!(kind, LineKind::Context | LineKind::Removed).then_some(old),
                    new: matches!(kind, LineKind::Context | LineKind::Added).then_some(new),
                    text: if kind == LineKind::Note {
                        "\\ No newline at end of file".into()
                    } else {
                        format!("l{i}")
                    },
                    kind,
                };
                old += usize::from(line.old.is_some());
                new += usize::from(line.new.is_some());
                line
            })
            .collect()
    }

    #[test]
    fn hunks_use_context_and_merge_when_touching() {
        let rows = lines("....-+..........+......");
        assert_eq!(hunks(&rows, 3), vec![1..9, 13..20]);
        let close = lines("..-......+..");
        assert_eq!(hunks(&close, 3), vec![0..12]);
        assert_eq!(hunk_at(&hunks(&rows, 3), 0), Some(1..9));
        assert_eq!(hunk_at(&hunks(&rows, 3), 10), Some(13..20));
        assert_eq!(hunk_at(&hunks(&rows, 3), 22), Some(13..20));
        assert_eq!(change_counts(&rows), (2, 1));
    }

    #[test]
    fn hunk_text_has_valid_header_and_markers() {
        let rows = lines("..-+..");
        assert_eq!(
            hunk_text(&rows, hunks(&rows, 1)[0].clone()),
            "@@ -2,3 +2,3 @@\n l1\n-l2\n+l3\n l4\n"
        );
        let added = lines("++\\");
        assert_eq!(
            hunk_text(&added, hunks(&added, 3)[0].clone()),
            "@@ -0,0 +1,2 @@\n+l0\n+l1\n\\ No newline at end of file\n"
        );
        let file = ChangedFile {
            path: "a.txt".into(),
            old_path: "a.txt".into(),
            status: "A".into(),
            untracked: false,
            staged: false,
            stat: None,
        };
        assert!(hunk_patch(&file, &added, 0..3).starts_with(
            "diff --git a/a.txt b/a.txt\n--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,2 @@\n"
        ));
    }

    #[test]
    fn change_blocks_are_runs_with_a_change() {
        let rows = lines(".-\\+..+.\\");
        assert_eq!(change_blocks(&rows), vec![1..4, 6..7]);
        assert_eq!(change_block_at(&rows, 2), Some(1..4));
        assert_eq!(change_block_at(&rows, 4), None);
        assert_eq!(change_block_at(&rows, 8), None);
    }

    #[test]
    fn block_hunk_turns_other_changes_into_the_base_side() {
        let rows = lines("..-+..+..");
        assert_eq!(
            block_hunk(&rows, 2..4, false, 1),
            "@@ -2,3 +2,3 @@\n l1\n-l2\n+l3\n l4\n"
        );
        // The later addition is not on the old side, so it is left out and
        // one more context line is taken instead.
        assert_eq!(
            block_hunk(&rows, 2..4, false, 3),
            "@@ -1,6 +1,6 @@\n l0\n l1\n-l2\n+l3\n l4\n l5\n l7\n"
        );
        // Reverse patches are based on the new side: the other removal is
        // gone there and the other addition is context.
        assert_eq!(
            block_hunk(&rows, 6..7, true, 2),
            "@@ -4,4 +4,5 @@\n l4\n l5\n+l6\n l7\n l8\n"
        );
        assert_eq!(
            block_hunk(&rows, 2..4, true, 3),
            "@@ -1,6 +1,6 @@\n l0\n l1\n-l2\n+l3\n l4\n l5\n l6\n"
        );
        let added = lines("++.");
        assert_eq!(
            block_hunk(&added, 0..2, false, 3),
            "@@ -1,1 +1,3 @@\n+l0\n+l1\n l2\n"
        );
        let eof = lines(".-\\+\\");
        assert_eq!(
            block_hunk(&eof, 1..5, false, 3),
            "@@ -1,2 +1,2 @@\n l0\n-l1\n\\ No newline at end of file\n+l3\n\\ No newline at end of file\n"
        );
    }

    #[test]
    fn first_changed_line_points_at_the_new_side() {
        assert_eq!(first_changed_line(&lines("...+.")), Some(4));
        assert_eq!(first_changed_line(&lines("..-.")), Some(3));
        assert_eq!(first_changed_line(&lines("...-")), Some(3));
        assert_eq!(first_changed_line(&lines("....")), None);
    }
}
