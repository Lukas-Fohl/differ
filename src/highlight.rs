//! Syntax highlighting of both sides of a diff with syntect.

use differ::git::{DiffLine, LineKind};
use eframe::egui::Color32;
use std::{ops::Range, path::Path, sync::OnceLock};
use syntect::{
    highlighting::{
        HighlightState, Highlighter, RangedHighlightIterator, StyleModifier, Theme, ThemeItem,
        ThemeSettings,
    },
    parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet},
};

/// Files with more text than this are shown without syntax colors.
pub const MAX_FILE_BYTES: usize = 1 << 20;
/// Longer lines are shown without syntax colors (and are not parsed).
pub const MAX_LINE_BYTES: usize = 2000;
/// Lines per part published by [`highlight_parts`].
pub const PART_LINES: usize = 256;

/// A run of text ending at byte `end` of the line, with its colors for the
/// dark and light themes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub end: usize,
    pub dark: Color32,
    pub light: Color32,
}

/// Spans of consecutive diff lines. Empty entries are rendered plain.
pub type LineSpans = Vec<Vec<Span>>;

struct Assets {
    syntaxes: SyntaxSet,
    dark: Theme,
    light: Theme,
}

/// The code colours of Visual Studio.
fn visual_studio(dark: bool) -> Theme {
    let rgb = |hex: u32| syntect::highlighting::Color {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
        a: 255,
    };
    let item = |(scopes, on_dark, on_light): (&str, u32, u32)| ThemeItem {
        scope: scopes.parse().expect("valid scope selectors"),
        style: StyleModifier {
            foreground: Some(rgb(if dark { on_dark } else { on_light })),
            ..Default::default()
        },
    };
    let scopes = [
        (
            "keyword, storage, constant.language, variable.language, entity.name.tag",
            0x569CD6,
            0x0000FF,
        ),
        ("keyword.operator, punctuation", 0xDCDCDC, 0x1E1E1E),
        ("keyword.control", 0xD8A0DF, 0x8F08C4),
        ("string", 0xD69D85, 0xA31515),
        ("constant.numeric", 0xB5CEA8, 0x098658),
        ("constant.character.escape", 0xFFD68F, 0xA0522D),
        (
            "comment, punctuation.definition.comment",
            0x6FAE5A,
            0x008000,
        ),
        (
            "entity.name.function, support.function, variable.function, support.macro, entity.name.macro",
            0xDCDCAA,
            0x74531F,
        ),
        (
            "entity.name.type, entity.name.struct, entity.name.enum, entity.name.class, entity.name.impl, entity.name.trait, support.type, support.class, storage.type.source",
            0x4EC9B0,
            0x217089,
        ),
        (
            "variable.parameter, entity.other.attribute-name, support.type.property-name",
            0x9CDCFE,
            0x1F377F,
        ),
        ("markup.heading", 0x569CD6, 0x0000FF),
    ];
    Theme {
        settings: ThemeSettings {
            foreground: Some(rgb(if dark { 0xDCDCDC } else { 0x1E1E1E })),
            ..Default::default()
        },
        scopes: scopes.into_iter().map(item).collect(),
        ..Default::default()
    }
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| Assets {
        syntaxes: SyntaxSet::load_defaults_newlines(),
        dark: visual_studio(true),
        light: visual_studio(false),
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

/// Load the syntax definitions ahead of the first file.
pub fn warm_up() {
    assets();
}

/// Parser and colour state after the lines of one side of the diff.
#[derive(Clone, PartialEq)]
struct Side {
    parser: ParseState,
    dark: HighlightState,
    light: HighlightState,
}

impl Side {
    /// Advance over `text` (ending in a newline) and return its spans.
    fn line(&mut self, text: &str, dark: &Highlighter, light: &Highlighter) -> Option<Vec<Span>> {
        let ops = self.parser.parse_line(text, &assets().syntaxes).ok()?;
        let runs = |state: &mut HighlightState, highlighter: &Highlighter| {
            RangedHighlightIterator::new(state, &ops, text, highlighter)
                .map(|(style, _, range)| (color(style.foreground), range))
                .collect::<Vec<_>>()
        };
        let dark_runs = runs(&mut self.dark, dark);
        let light_runs = runs(&mut self.light, light);
        Some(merge(&dark_runs, &light_runs, text.len() - 1))
    }
}

/// Highlight a whole-file diff from the top, handing over the spans of every
/// [`PART_LINES`] lines as soon as they are known. `publish` returns whether
/// to go on. Unsupported and very large files publish nothing.
///
/// The old and new text are highlighted separately, so multi-line constructs
/// keep correct state on both sides. The sides share one state until a change
/// makes them differ and again once they agree, so unchanged text is parsed
/// only once.
pub fn highlight_parts(
    path: &Path,
    lines: &[DiffLine],
    publish: &mut dyn FnMut(usize, LineSpans) -> bool,
) {
    if lines.iter().map(|line| line.text.len() + 1).sum::<usize>() > MAX_FILE_BYTES {
        return;
    }
    let assets = assets();
    let first_line = lines
        .iter()
        .find(|line| line.kind != LineKind::Note)
        .map_or("", |line| line.text.as_str());
    let Some(syntax) = find_syntax(&assets.syntaxes, path, first_line) else {
        return;
    };
    let dark = Highlighter::new(&assets.dark);
    let light = Highlighter::new(&assets.light);
    // The old side matters only up to its last removed line.
    let last_removed = lines
        .iter()
        .rposition(|line| line.kind == LineKind::Removed);
    let mut new = Side {
        parser: ParseState::new(syntax),
        dark: HighlightState::new(&dark, ScopeStack::new()),
        light: HighlightState::new(&light, ScopeStack::new()),
    };
    // The old side, while it differs from the new one.
    let mut old: Option<Side> = None;
    let mut text = String::new();
    for (part, chunk) in lines.chunks(PART_LINES).enumerate() {
        let mut out = vec![Vec::new(); chunk.len()];
        for (offset, line) in chunk.iter().enumerate() {
            if line.kind == LineKind::Note || line.text.len() > MAX_LINE_BYTES {
                continue;
            }
            let old_matters = last_removed.is_some_and(|last| part * PART_LINES + offset <= last);
            if !old_matters {
                old = None;
            }
            text.clear();
            text.push_str(&line.text);
            text.push('\n');
            let spans = match line.kind {
                LineKind::Removed => old
                    .get_or_insert_with(|| new.clone())
                    .line(&text, &dark, &light),
                LineKind::Added => {
                    if old_matters && old.is_none() {
                        old = Some(new.clone());
                    }
                    new.line(&text, &dark, &light)
                }
                _ => {
                    if old.as_ref() == Some(&new) {
                        old = None;
                    }
                    if let Some(old) = &mut old {
                        old.line(&text, &dark, &light);
                    }
                    new.line(&text, &dark, &light)
                }
            };
            let Some(spans) = spans else {
                return;
            };
            out[offset] = spans;
        }
        if !publish(part, out) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlight(path: &Path, lines: &[DiffLine]) -> LineSpans {
        let mut out = Vec::new();
        highlight_parts(path, lines, &mut |_, part| {
            out.extend(part);
            true
        });
        out
    }

    fn line(kind: LineKind, text: &str) -> DiffLine {
        DiffLine {
            old: None,
            new: None,
            text: text.into(),
            kind,
        }
    }

    #[test]
    fn publishes_parts_in_order_until_told_to_stop() {
        let lines = vec![line(LineKind::Added, "fn main() {}"); PART_LINES * 2 + 1];
        let mut parts = Vec::new();
        highlight_parts(Path::new("a.rs"), &lines, &mut |part, spans| {
            parts.push((part, spans.len()));
            part < 1
        });
        assert_eq!(parts, [(0, PART_LINES), (1, PART_LINES)]);
        assert_eq!(highlight(Path::new("a.rs"), &lines).len(), lines.len());
    }

    /// Sharing state between the sides must not change any colour.
    #[test]
    fn shared_state_matches_highlighting_each_side_alone() {
        use LineKind::*;
        let lines: Vec<_> = [
            (Context, "fn main() {"),
            (Added, "    /* opened on the new side only"),
            (Context, "    let a = \"text\"; // both"),
            (Removed, "    let b = 'x'; /* and on the old"),
            (Added, "    closed */ let b = 2;"),
            (Context, "    let c = 3; */"),
            (Context, "    let d = \"four\";"),
            (Removed, "    let e = r#\"raw"),
            (Removed, "    still raw\"#;"),
            (Added, "    let e = 5;"),
            (Context, "    let f = 6;"),
            (Added, "    let g = 7;"),
            (Context, "}"),
        ]
        .into_iter()
        .map(|(kind, text)| line(kind, text))
        .collect();
        let shared = highlight(Path::new("a.rs"), &lines);
        for side in [Removed, Added] {
            let kept: Vec<usize> = (0..lines.len())
                .filter(|&i| lines[i].kind == Context || lines[i].kind == side)
                .collect();
            let alone: Vec<_> = kept
                .iter()
                .map(|&i| line(Context, &lines[i].text))
                .collect();
            let alone = highlight(Path::new("a.rs"), &alone);
            for (&index, expected) in kept.iter().zip(&alone) {
                if lines[index].kind == side || side == Added {
                    assert_eq!(&shared[index], expected, "{side:?} line {index}");
                }
            }
        }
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
