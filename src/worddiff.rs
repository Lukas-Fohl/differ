//! Intra-line (word-level) change detection for paired removed/added lines.

use crate::git::{DiffLine, LineKind};
use std::collections::HashMap;
use std::ops::Range;

/// Lines longer than this (in bytes) are not compared token by token.
const MAX_LINE_BYTES: usize = 2000;
/// Upper bound on the LCS table size (tokens × tokens) after trimming.
const MAX_CELLS: usize = 250_000;

/// Changed byte ranges of the original line text, keyed by diff-line index.
/// Lines without an entry have no intra-line emphasis.
pub type Emphasis = HashMap<usize, Vec<Range<usize>>>;

/// Split text into word, whitespace-run, and single-punctuation tokens.
/// Returns byte ranges covering the whole string.
pub fn tokenize(text: &str) -> Vec<Range<usize>> {
    #[derive(PartialEq, Clone, Copy)]
    enum Class {
        Word,
        Space,
        Other,
    }
    fn class(c: char) -> Class {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    }
    let mut tokens: Vec<Range<usize>> = Vec::new();
    let mut previous = None;
    for (start, c) in text.char_indices() {
        let current = class(c);
        let end = start + c.len_utf8();
        match tokens.last_mut() {
            Some(last) if previous == Some(current) && current != Class::Other => last.end = end,
            _ => tokens.push(start..end),
        }
        previous = Some(current);
    }
    tokens
}

/// Pair the n-th removed line with the n-th added line of every change run,
/// exactly as side-by-side mode aligns them. Notes inside runs are skipped.
pub fn change_pairs(lines: &[DiffLine]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != LineKind::Removed {
            i += 1;
            continue;
        }
        let mut removed = Vec::new();
        while i < lines.len() && matches!(lines[i].kind, LineKind::Removed | LineKind::Note) {
            if lines[i].kind == LineKind::Removed {
                removed.push(i);
            }
            i += 1;
        }
        let mut added = Vec::new();
        while i < lines.len() && matches!(lines[i].kind, LineKind::Added | LineKind::Note) {
            if lines[i].kind == LineKind::Added {
                added.push(i);
            }
            i += 1;
        }
        pairs.extend(removed.into_iter().zip(added));
    }
    pairs
}

/// Compute the changed byte ranges of `old` and `new`. Returns `None` when the
/// lines are too large to compare or share no non-whitespace token, in which
/// case callers should rely on whole-line highlighting only.
pub fn changed_ranges(old: &str, new: &str) -> Option<ChangedRanges> {
    let mut unlimited = usize::MAX;
    changed_ranges_within(old, new, &mut unlimited)
}

/// Changed byte ranges of the old and new line.
pub type ChangedRanges = (Vec<Range<usize>>, Vec<Range<usize>>);

/// Total LCS cells one file may spend on intra-line comparison.
const FILE_CELL_BUDGET: usize = 40_000_000;

fn changed_ranges_within(old: &str, new: &str, budget: &mut usize) -> Option<ChangedRanges> {
    if old.len() > MAX_LINE_BYTES || new.len() > MAX_LINE_BYTES {
        return None;
    }
    let a = tokenize(old);
    let b = tokenize(new);
    let same = |i: usize, j: usize| old[a[i].clone()] == new[b[j].clone()];
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && same(prefix, prefix) {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && same(a.len() - 1 - suffix, b.len() - 1 - suffix)
    {
        suffix += 1;
    }
    let (n, m) = (a.len() - prefix - suffix, b.len() - prefix - suffix);
    let cells = n.saturating_mul(m);
    if cells > MAX_CELLS || cells > *budget {
        return None;
    }
    *budget -= cells;
    // Longest common subsequence over the middle tokens.
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if same(prefix + i, prefix + j) {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut keep_a = vec![false; n];
    let mut keep_b = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if same(prefix + i, prefix + j) {
            keep_a[i] = true;
            keep_b[j] = true;
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let common_word = (0..a.len()).any(|k| {
        let kept = k < prefix || k >= a.len() - suffix || keep_a[k - prefix];
        kept && !old[a[k].clone()].trim().is_empty()
    });
    if !common_word {
        return None;
    }
    let ranges = |tokens: &[Range<usize>], keep: &[bool]| {
        let mut out: Vec<Range<usize>> = Vec::new();
        for (k, kept) in keep.iter().enumerate() {
            if *kept {
                continue;
            }
            let token = tokens[prefix + k].clone();
            match out.last_mut() {
                Some(last) if last.end == token.start => last.end = token.end,
                _ => out.push(token),
            }
        }
        out
    };
    Some((ranges(&a, &keep_a), ranges(&b, &keep_b)))
}

/// Intra-line emphasis for every paired removed/added line of a diff.
pub fn emphasis(lines: &[DiffLine]) -> Emphasis {
    let mut out = Emphasis::new();
    let mut budget = FILE_CELL_BUDGET;
    for (old, new) in change_pairs(lines) {
        if let Some((a, b)) = changed_ranges_within(&lines[old].text, &lines[new].text, &mut budget)
        {
            if !a.is_empty() {
                out.insert(old, a);
            }
            if !b.is_empty() {
                out.insert(new, b);
            }
        }
    }
    out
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

    fn texts<'a>(text: &'a str, ranges: &[Range<usize>]) -> Vec<&'a str> {
        ranges.iter().map(|r| &text[r.clone()]).collect()
    }

    #[test]
    fn tokenizes_words_whitespace_and_punctuation() {
        let text = "let  x_1=foo(é);";
        assert_eq!(
            texts(text, &tokenize(text)),
            vec!["let", "  ", "x_1", "=", "foo", "(", "é", ")", ";"]
        );
        assert!(tokenize("").is_empty());
    }

    #[test]
    fn finds_changed_words_on_both_sides() {
        let old = "let total = price * count;";
        let new = "let total = cost * count + tax;";
        let (a, b) = changed_ranges(old, new).unwrap();
        assert_eq!(texts(old, &a), vec!["price"]);
        assert_eq!(texts(new, &b), vec!["cost", " + tax"]);
    }

    #[test]
    fn pure_insertions_only_mark_the_new_side() {
        let (a, b) = changed_ranges("foo(a)", "foo(a, b)").unwrap();
        assert!(a.is_empty());
        assert_eq!(texts("foo(a, b)", &b), vec![", b"]);
    }

    #[test]
    fn unrelated_or_huge_lines_fall_back_to_whole_line() {
        assert_eq!(changed_ranges("alpha beta", "gamma delta"), None);
        let long = "x ".repeat(MAX_LINE_BYTES);
        assert_eq!(changed_ranges(&long, "x"), None);
    }

    #[test]
    fn pairs_runs_like_split_mode_and_builds_emphasis() {
        let lines = [
            line(LineKind::Context, "same"),
            line(LineKind::Removed, "value = 1"),
            line(LineKind::Removed, "other = 2"),
            line(LineKind::Note, "\\ No newline at end of file"),
            line(LineKind::Added, "value = 3"),
            line(LineKind::Context, "tail"),
            line(LineKind::Added, "lonely"),
        ];
        assert_eq!(change_pairs(&lines), vec![(1, 4)]);
        let emphasis = emphasis(&lines);
        let changed = vec![Range { start: 8, end: 9 }];
        assert_eq!(emphasis.get(&1), Some(&changed));
        assert_eq!(emphasis.get(&4), Some(&changed));
        assert_eq!(emphasis.len(), 2);
    }
}
