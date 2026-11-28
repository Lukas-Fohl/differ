//! Syntax highlighting of both sides of a diff with syntect.

use bevy_egui::egui::Color32;
use differ::git::{DiffLine, LineKind};
use std::{ops::Range, path::Path, sync::OnceLock};
use syntect::{
    highlighting::{HighlightState, Highlighter, RangedHighlightIterator, Theme, ThemeSet},
    parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet},
};

/// Files with more text than this are shown without syntax colors.
pub const MAX_FILE_BYTES: usize = 1 << 20;
/// Longer lines are shown without syntax colors (and are not parsed).
pub const MAX_LINE_BYTES: usize = 2000;

/// A run of text ending at byte `end` of the line, with its colors for the
/// dark and light themes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub end: usize,
    pub dark: Color32,
    pub light: Color32,
}

/// Per diff line spans. Missing or empty entries are rendered plain.
pub type LineSpans = Vec<Vec<Span>>;

struct Assets {
    syntaxes: SyntaxSet,
    dark: Theme,
    light: Theme,
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let mut themes = ThemeSet::load_defaults().themes;
        Assets {
            syntaxes: SyntaxSet::load_defaults_newlines(),
            dark: themes.remove("base16-ocean.dark").unwrap_or_default(),
            light: themes.remove("InspiredGitHub").unwrap_or_default(),
        }
    })
}

fn find_syntax<'a>(
    syntaxes: &'a SyntaxSet,
    path: &Path,
    first_line: &str,
) -> Option<&'a SyntaxReference> {
    let by_name = |name: Option<&std::ffi::OsStr>| {
        name.and_then(|name| name.to_str())
            .and_then(|name| syntaxes.find_syntax_by_extension(name))
    };
    by_name(path.extension())
        .or_else(|| by_name(path.file_name()))
        .or_else(|| syntaxes.find_syntax_by_first_line(first_line))
        .filter(|syntax| syntax.name != "Plain Text")
}

fn color(color: syntect::highlighting::Color) -> Color32 {
    Color32::from_rgb(color.r, color.g, color.b)
}

/// Combine the dark and light runs of one line into shared spans.
fn merge(
    dark: &[(Color32, Range<usize>)],
    light: &[(Color32, Range<usize>)],
    len: usize,
) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let (mut d, mut l, mut position) = (0, 0, 0);
    while position < len && d < dark.len() && l < light.len() {
        let end = dark[d].1.end.min(light[l].1.end).min(len);
        let span = Span {
            end,
            dark: dark[d].0,
            light: light[l].0,
        };
        match spans.last_mut() {
            Some(last) if last.dark == span.dark && last.light == span.light => last.end = end,
            _ if end > position => spans.push(span),
            _ => {}
        }
        position = end;
        if dark[d].1.end <= position {
            d += 1;
        }
        if light[l].1.end <= position {
            l += 1;
        }
    }
    spans
}

/// Highlight the old and new file text separately, so multi-line constructs
/// are parsed with correct state, and return spans for every diff line.
/// Returns an empty list when the file is unsupported or too large.
#[cfg(test)]
pub fn highlight(path: &Path, lines: &[DiffLine]) -> LineSpans {
    highlight_until(path, lines, &|| false)
}

/// Like [`highlight`], but gives up (returning an empty list) once
/// `cancelled` returns true; it is polled every few hundred lines.
pub fn highlight_until(path: &Path, lines: &[DiffLine], cancelled: &dyn Fn() -> bool) -> LineSpans {
    if lines.iter().map(|line| line.text.len() + 1).sum::<usize>() > MAX_FILE_BYTES {
        return Vec::new();
    }
    let assets = assets();
    let first_line = lines
        .iter()
        .find(|line| line.kind != LineKind::Note)
        .map_or("", |line| line.text.as_str());
    let Some(syntax) = find_syntax(&assets.syntaxes, path, first_line) else {
        return Vec::new();
    };
    let dark = Highlighter::new(&assets.dark);
    let light = Highlighter::new(&assets.light);
    let mut out = vec![Vec::new(); lines.len()];
    // The old side only needs parsing up to its last removed line.
    let last_removed = lines
        .iter()
        .rposition(|line| line.kind == LineKind::Removed);
    for new in [false, true] {
        let end = if new {
            lines.len()
        } else {
            match last_removed {
                Some(last) => last + 1,
                None => continue,
            }
        };
        let mut parser = ParseState::new(syntax);
        let mut dark_state = HighlightState::new(&dark, ScopeStack::new());
        let mut light_state = HighlightState::new(&light, ScopeStack::new());
        let mut text = String::new();
        for (index, line) in lines[..end].iter().enumerate() {
            if index % 256 == 0 && cancelled() {
                return Vec::new();
            }
            let (present, store) = match line.kind {
                LineKind::Context => (true, new),
                LineKind::Added => (new, new),
                LineKind::Removed => (!new, !new),
                LineKind::Note => (false, false),
            };
            if !present || line.text.len() > MAX_LINE_BYTES {
                continue;
            }
            text.clear();
            text.push_str(&line.text);
            text.push('\n');
            let Ok(ops) = parser.parse_line(&text, &assets.syntaxes) else {
                break;
            };
            let runs = |state: &mut HighlightState, highlighter: &Highlighter| {
                RangedHighlightIterator::new(state, &ops, &text, highlighter)
                    .map(|(style, _, range)| (color(style.foreground), range))
                    .collect::<Vec<_>>()
            };
            let dark_runs = runs(&mut dark_state, &dark);
            let light_runs = runs(&mut light_state, &light);
            if store {
                out[index] = merge(&dark_runs, &light_runs, line.text.len());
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

    #[test]
    fn cancelled_highlighting_returns_nothing() {
        let lines = [line(LineKind::Added, "fn main() {}")];
        assert!(highlight_until(Path::new("a.rs"), &lines, &|| true).is_empty());
        assert_eq!(highlight(Path::new("a.rs"), &lines).len(), 1);
    }

    #[test]
    fn merges_runs_with_different_boundaries() {
        let (a, b, c) = (Color32::RED, Color32::GREEN, Color32::BLUE);
        let spans = merge(&[(a, 0..4), (b, 4..9)], &[(c, 0..2), (c, 2..9)], 8);
        assert_eq!(
            spans,
            vec![
                Span {
                    end: 4,
                    dark: a,
                    light: c
                },
                Span {
                    end: 8,
                    dark: b,
                    light: c
                },
            ]
        );
    }

    #[test]
    fn highlights_each_side_with_its_own_multiline_state() {
        let lines = [
            line(LineKind::Context, "fn main() {"),
            line(LineKind::Removed, "    /* old"),
            line(LineKind::Added, "    let x = 1;"),
            line(LineKind::Removed, "    still comment */"),
            line(LineKind::Context, "}"),
        ];
        let spans = highlight(Path::new("src/main.rs"), &lines);
        assert_eq!(spans.len(), lines.len());
        for (index, line) in lines.iter().enumerate() {
            assert_eq!(spans[index].last().map(|s| s.end), Some(line.text.len()));
        }
        // The removed line continues the old side's block comment, so it is
        // a single comment-colored run after its indentation.
        let comment = spans[1].last().unwrap().dark;
        assert!(spans[3].iter().all(|s| s.dark == comment));
        // The added line is code and gets several colors.
        assert!(spans[2].len() > 2);
    }

    #[test]
    fn unknown_or_huge_files_are_plain() {
        let lines = [line(LineKind::Added, "hello")];
        assert!(highlight(Path::new("notes.unknown-ext"), &lines).is_empty());
        let huge = [line(LineKind::Added, &"x".repeat(MAX_FILE_BYTES + 1))];
        assert!(highlight(Path::new("a.rs"), &huge).is_empty());
        let long = [line(LineKind::Added, &"x".repeat(MAX_LINE_BYTES + 1))];
        assert!(highlight(Path::new("a.rs"), &long)[0].is_empty());
    }
}
