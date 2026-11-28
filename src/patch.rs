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
    fn first_changed_line_points_at_the_new_side() {
        assert_eq!(first_changed_line(&lines("...+.")), Some(4));
        assert_eq!(first_changed_line(&lines("..-.")), Some(3));
        assert_eq!(first_changed_line(&lines("...-")), Some(3));
        assert_eq!(first_changed_line(&lines("....")), None);
    }
}
