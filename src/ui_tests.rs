//! Whole-window UI tests: [`draw_ui`] runs headlessly in an `egui_kittest`
//! harness against a fixed, in-memory comparison.
//!
//! - Layout tests read egui's widget rects and need no GPU, so they are
//!   robust across drivers.
//! - Snapshot tests render with wgpu (kittest prefers a CPU adapter such as
//!   lavapipe) at 1 pixel per point and compare against the PNGs in
//!   `tests/snapshots`. After an intended visual change, run
//!   `UPDATE_SNAPSHOTS=1 cargo test` and commit the updated images.
//!
//! Nothing here touches the user's settings file: `draw_ui` never saves, and
//! the repository path does not exist, so nothing is read from disk.

use super::*;
use egui_kittest::{Harness, kittest::Queryable};

const REPO: &str = "/nonexistent-differ-ui-test/repo";
const SIZES: [(f32, f32); 3] = [(941.0, 1140.0), (1900.0, 1100.0), (700.0, 700.0)];
/// Slack for float rounding in rect comparisons.
const EPS: f32 = 0.5;

struct Scene {
    viewer: Viewer,
    /// Keeps the request channel open so background requests (auto-refresh)
    /// are queued instead of failing, and tests can inspect them.
    requests: mpsc::Receiver<Request>,
}

fn changed(path: &str, status: &str, staged: bool, added: u32, removed: u32) -> git::ChangedFile {
    git::ChangedFile {
        path: path.into(),
        old_path: path.into(),
        status: status.into(),
        untracked: status == "?",
        staged,
        stat: Some(git::DiffStat::Lines { added, removed }),
    }
}

/// A file with three change blocks separated by collapsed context.
fn sample_diff() -> FileDiff {
    let mut rows = Vec::new();
    let (mut old, mut new) = (1, 1);
    let mut push = |kind: LineKind, text: String, old_n: &mut usize, new_n: &mut usize| {
        let (o, n) = match kind {
            LineKind::Added => (None, Some(*new_n)),
            LineKind::Removed => (Some(*old_n), None),
            _ => (Some(*old_n), Some(*new_n)),
        };
        if o.is_some() {
            *old_n += 1;
        }
        if n.is_some() {
            *new_n += 1;
        }
        rows.push(git::DiffLine {
            old: o,
            new: n,
            text,
            kind,
        });
    };
    for block in 0..3 {
        push(
            LineKind::Context,
            format!("fn section_{block}(viewer: &mut Viewer) {{"),
            &mut old,
            &mut new,
        );
        for line in 0..12 {
            push(
                LineKind::Context,
                format!("    let value_{line} = compute({block}, {line});"),
                &mut old,
                &mut new,
            );
        }
        push(
            LineKind::Removed,
            format!("    viewer.redraw({block});"),
            &mut old,
            &mut new,
        );
        push(
            LineKind::Added,
            format!("    viewer.redraw_all({block}, true);"),
            &mut old,
            &mut new,
        );
        push(
            LineKind::Added,
            "    // Keep the selection in view.".into(),
            &mut old,
            &mut new,
        );
        push(LineKind::Context, "}".into(), &mut old, &mut new);
    }
    FileDiff {
        rows,
        summary: None,
    }
}

fn history() -> History {
    History {
        branches: git::Branches {
            local: vec!["feature/sidebar-polish".into(), "main".into()],
            current: Some("main".into()),
        },
        source: "refs/heads/main".into(),
        commits: vec![git::CommitSummary {
            id: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678".into(),
            short_id: "a1b2c3d".into(),
            subject: "Polish the sidebar".into(),
            author: "Test Author".into(),
            time: 0,
            date: "2026-01-01 12:00".into(),
        }],
        has_more: false,
    }
}

fn scene(files: Vec<git::ChangedFile>, selected: Option<usize>) -> Scene {
    let mut viewer = Viewer::start(
        cli::Options {
            repo: Some(REPO.into()),
            target: git::Target::Worktree,
        },
        Settings::default(),
    );
    let (tx, requests) = mpsc::channel();
    viewer.requests = tx;
    // Ignore the startup worker: everything is prepared below.
    let (_tx, events) = mpsc::channel();
    viewer.events = events;
    viewer.loading = false;
    viewer.settings.theme = settings::Theme::Dark;
    viewer.history = Some(history());
    let c = Arc::new(Comparison {
        repo: REPO.into(),
        old: "INDEX".into(),
        new: "WORKTREE".into(),
        label: "Working-tree changes · main".into(),
        working_tree: true,
        files,
    });
    viewer.tree = Tree::new(&c, false);
    viewer.staged_tree = Tree::new(&c, true);
    if let Some(index) = selected {
        let prepared = Prepared::new(sample_diff());
        // Decorate now so syntax colors do not arrive asynchronously.
        prepared.decorate(&c.files[index].path);
        viewer.cache.insert(index, Ok(Arc::new(prepared)));
    }
    viewer.selected = selected;
    viewer.comparison = Some(c);
    Scene { viewer, requests }
}

const LONG_NAME: &str =
    "assets/a-really-long-generated-file-name-that-keeps-going-well-past-the-sidebar-edge.json";

/// Staged and unstaged files, a partially staged file (selected), deep and
/// compacted folders, and a very long file name.
fn working_tree() -> Scene {
    let files = vec![
        changed("src/app/main.rs", "M", true, 4, 1),
        changed("docs/guide.md", "A", true, 30, 0),
        changed("src/app/main.rs", "M", false, 6, 3),
        changed(
            "src/ui/widgets/deeply/nested/folder/structure/component_view.rs",
            "M",
            false,
            120,
            48,
        ),
        changed(LONG_NAME, "?", false, 1, 0),
        changed("README.md", "M", false, 2, 2),
        changed("old/removed.txt", "D", false, 0, 14),
    ];
    scene(files, Some(2))
}

fn harness(scene: Scene, (width, height): (f32, f32)) -> Harness<'static, Scene> {
    let mut fonts = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(width, height))
        .with_pixels_per_point(1.0)
        .build_state(
            move |ctx, scene: &mut Scene| {
                if !fonts {
                    install_fonts(ctx);
                    fonts = true;
                }
                draw_ui(ctx, &mut scene.viewer);
            },
            scene,
        );
    // The app keeps asking for delayed repaints (auto-refresh polling), so
    // run a fixed number of frames instead of `run()`; this lets layout and
    // animations settle.
    harness.run_steps(6);
    harness
}

/// Widget rects of the last completed pass on panel (background) layers.
fn panel_widgets(ctx: &egui::Context) -> Vec<egui::WidgetRect> {
    ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .filter(|(layer, _)| layer.order == egui::Order::Background)
            .flat_map(|(_, widgets)| widgets.iter().copied())
            .collect()
    })
}

fn panel_rect(ctx: &egui::Context, id: &str) -> egui::Rect {
    egui::containers::panel::PanelState::load(ctx, egui::Id::new(id))
        .unwrap_or_else(|| panic!("panel {id:?} was not shown"))
        .rect
}

fn sidebar_fits(harness: &Harness<'_, Scene>, label: &str) {
    let ctx = &harness.ctx;
    let sidebar = panel_rect(ctx, "files");
    let widgets: Vec<_> = panel_widgets(ctx)
        .into_iter()
        .filter(|widget| sidebar.contains(widget.interact_rect.center()))
        .collect();
    // Sections, folders and files of `working_tree`, plus the header.
    assert!(
        widgets.len() >= 15,
        "{label}: only {} widgets found in the sidebar",
        widgets.len()
    );
    for widget in widgets {
        assert!(
            widget.rect.left() >= sidebar.left() - EPS
                && widget.rect.right() <= sidebar.right() + EPS,
            "{label}: sidebar widget {:?} spans x {:.1}..{:.1}, outside the sidebar x {:.1}..{:.1} \
             (rows must truncate, not overflow into a horizontal scroll)",
            widget.id,
            widget.rect.left(),
            widget.rect.right(),
            sidebar.left(),
            sidebar.right(),
        );
    }
}

/// No widget leaves the window: neither the diff header's controls nor the
/// toolbar's (e.g. the View menu pushed off the left edge).
fn window_fits(harness: &Harness<'_, Scene>, label: &str) {
    let ctx = &harness.ctx;
    let window = ctx.content_rect().expand(EPS);
    for widget in panel_widgets(ctx) {
        // Scroll-area content and code cells in a horizontally scrolled
        // column are clipped by their container on purpose; the named
        // controls below are checked whether clipped or not.
        let clipped = widget.interact_rect.width() < widget.rect.width() - EPS
            || widget.interact_rect.height() < widget.rect.height() - EPS;
        assert!(
            clipped || window.contains_rect(widget.rect),
            "{label}: widget {:?} at {:?} is not inside the window {window:?}",
            widget.id,
            widget.rect,
        );
    }
    for name in [
        "View",
        "Inline",
        "Side by side",
        "Changes",
        "Full file",
        "Copy",
        "Open",
        "Stage file",
        "Unstage file",
    ] {
        for node in harness.query_all_by_label(name) {
            let rect = node.rect();
            assert!(
                window.contains_rect(rect),
                "{label}: {name:?} at {rect:?} is not inside the window {window:?}",
            );
        }
    }
}

/// The View menu button stays a single line inside the toolbar.
fn view_menu_is_one_line(harness: &Harness<'_, Scene>, label: &str) {
    let rect = harness.get_by_label("View").rect();
    let row = harness.ctx.style().spacing.interact_size.y;
    assert!(
        rect.height() <= row + EPS,
        "{label}: the View menu button is {:.1} high, more than one row ({row:.1}); \
         its label wrapped",
        rect.height(),
    );
    let toolbar = panel_rect(&harness.ctx, "toolbar").expand(EPS);
    assert!(
        toolbar.contains_rect(rect),
        "{label}: the View menu button at {rect:?} is outside the toolbar {toolbar:?}",
    );
}

fn toolbar_rows(harness: &Harness<'_, Scene>) -> f32 {
    let style = harness.ctx.style();
    let toolbar = panel_rect(&harness.ctx, "toolbar");
    // Vertical margins of the toolbar panel: 12 + 8.
    let content = toolbar.height() - 20.0;
    let row = style.spacing.interact_size.y + style.spacing.item_spacing.y;
    (content + style.spacing.item_spacing.y) / row
}

#[test]
fn working_tree_layout_fits_at_every_size() {
    for size in SIZES {
        let label = format!("{}x{}", size.0, size.1);
        let harness = harness(working_tree(), size);
        sidebar_fits(&harness, &label);
        window_fits(&harness, &label);
        view_menu_is_one_line(&harness, &label);
        if size.0 <= 700.0 {
            let rows = toolbar_rows(&harness);
            assert!(
                rows <= 2.0 + 0.05,
                "{label}: the toolbar takes {rows:.2} rows, more than 2"
            );
        }
    }
    // A sidebar dragged as wide as it goes leaves the diff pane its minimum
    // width: the header's toggle groups must wrap instead of running off.
    for size in [SIZES[0], SIZES[2]] {
        let label = format!("{}x{} with the widest sidebar", size.0, size.1);
        let mut scene = working_tree();
        scene.viewer.settings.sidebar_width = settings::SIDEBAR_MAX;
        let harness = harness(scene, size);
        sidebar_fits(&harness, &label);
        window_fits(&harness, &label);
        view_menu_is_one_line(&harness, &label);
    }
}

#[test]
fn side_by_side_and_empty_state_fit() {
    for size in SIZES {
        let label = format!("side by side {}x{}", size.0, size.1);
        let mut s = working_tree();
        s.viewer.settings.split = true;
        s.viewer.settings.full = true;
        let harness = harness(s, size);
        sidebar_fits(&harness, &label);
        window_fits(&harness, &label);
    }
    let harness = harness(scene(Vec::new(), None), SIZES[2]);
    harness.get_by_label("Compare with a branch or commit…");
    window_fits(&harness, "empty state");
    view_menu_is_one_line(&harness, "empty state");
}

/// Every non-ASCII character in a string or char literal under `src/` must
/// have a glyph in the proportional font, or egui draws an empty box.
#[test]
fn ui_symbols_have_glyphs() {
    let ctx = egui::Context::default();
    install_fonts(&ctx);
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // Each missing character with the places it is used.
    let mut missing: std::collections::BTreeMap<char, Vec<String>> = Default::default();
    let mut checked = 0;
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    paths.sort();
    for path in paths {
        let source = std::fs::read_to_string(&path).unwrap();
        for (line, c) in literal_chars(&source) {
            if c.is_ascii() || c.is_whitespace() {
                continue;
            }
            checked += 1;
            let present =
                ctx.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::proportional(14.0), c));
            if !present {
                let name = path.file_name().unwrap().to_string_lossy();
                missing.entry(c).or_default().push(format!("{name}:{line}"));
            }
        }
    }
    assert!(
        checked > 0,
        "no non-ASCII UI characters found under {dir:?}"
    );
    let report: Vec<String> = missing
        .iter()
        .map(|(c, places)| {
            let shown = places
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = places.len().saturating_sub(3);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!("  {c:?} (U+{:04X}) used at {shown}{more}", *c as u32)
        })
        .collect();
    assert!(
        report.is_empty(),
        "characters in UI strings have no glyph in the proportional font, so egui \
         draws them as empty boxes (add a fallback font in install_fonts):\n{}",
        report.join("\n")
    );
}

/// The characters inside string and char literals, with 1-based line
/// numbers. Comments are skipped; this is a simple lexer, not a full one.
fn literal_chars(source: &str) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut chars = source.chars().peekable();
    let mut line = 1;
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        match c {
            '\n' => line += 1,
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        line += 1;
                        break;
                    }
                }
            }
            '"' => {
                let mut escaped = false;
                for c in chars.by_ref() {
                    if c == '\n' {
                        line += 1;
                    }
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    } else {
                        out.push((line, c));
                    }
                }
            }
            // A char literal such as '→' (not a lifetime like 'a).
            '\'' if !prev.is_alphanumeric() => {
                let mut ahead = chars.clone();
                if let (Some(c), Some('\'')) = (ahead.next(), ahead.next())
                    && c != '\\'
                {
                    out.push((line, c));
                    chars.next();
                    chars.next();
                }
            }
            _ => {}
        }
        prev = c;
    }
    out
}

#[test]
fn literal_scanner_finds_strings_and_chars_but_not_comments() {
    let found: String = literal_chars("// → no\nlet a = \"x→\\\"y\"; let b = '↑'; fn f<'a>() {}")
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    assert_eq!(found, "x→y↑");
}

/// Click `count` times in quick succession at `pos`.
fn click(harness: &mut Harness<'_, Scene>, pos: egui::Pos2, count: usize) {
    harness.event(egui::Event::PointerMoved(pos));
    harness.step();
    for _ in 0..count {
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.step();
    }
}

#[test]
fn folder_caret_collapses_and_double_click_stages() {
    let mut harness = harness(working_tree(), SIZES[0]);
    // The harness advances 0.25 s per event, slower than a real double click.
    harness
        .ctx
        .options_mut(|options| options.input_options.max_double_click_delay = 1.0);
    let id = egui::Id::new((
        "sidebar_dir",
        &std::path::PathBuf::from(REPO),
        false,
        std::path::Path::new("old"),
    ));
    let open = |harness: &Harness<'_, Scene>| {
        egui::collapsing_header::CollapsingState::load_with_default_open(&harness.ctx, id, true)
            .is_open()
    };
    let rect = |harness: &Harness<'_, Scene>, id: egui::Id| {
        harness.ctx.read_response(id).expect("widget shown").rect
    };
    let row = rect(&harness, id.with("row")).center();
    let caret = rect(&harness, id.with("row").with("caret")).center();

    // A double click on the caret toggles twice and never stages.
    click(&mut harness, caret, 1);
    assert!(!open(&harness), "the caret collapses the folder");
    click(&mut harness, caret, 1);
    assert!(open(&harness), "the caret expands the folder");
    assert!(!harness.state().viewer.staging_pending);

    // Let the double-click window pass before clicking the row.
    harness.run_steps(8);
    click(&mut harness, row, 1);
    assert!(open(&harness), "a single click on the row does nothing");
    assert!(!harness.state().viewer.staging_pending);

    harness.run_steps(8);
    click(&mut harness, row, 2);
    assert!(open(&harness), "a double click does not collapse");
    let staged = harness
        .state()
        .requests
        .try_iter()
        .find_map(|request| match request {
            Request::ToggleStaging(_, _, files) => Some(files),
            _ => None,
        })
        .expect("a double click stages the folder");
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].path, std::path::Path::new("old/removed.txt"));
}

#[test]
fn clicking_the_waveform_selects_the_file_under_the_pointer() {
    let mut harness = harness(working_tree(), SIZES[0]);
    let wave = panel_rect(&harness.ctx, "wave");
    // Staged files come first, in sidebar order: docs/guide.md, then main.rs.
    click(&mut harness, wave.left_center() + egui::vec2(12.0, 0.0), 1);
    assert_eq!(harness.state().viewer.selected, Some(1));
    // The last unstaged file is README.md.
    click(&mut harness, wave.right_center() - egui::vec2(20.0, 0.0), 1);
    assert_eq!(harness.state().viewer.selected, Some(5));
    assert!(!harness.state().viewer.staging_pending);
}

fn key(harness: &mut Harness<'_, Scene>, key: egui::Key, text: Option<&str>) {
    harness.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    if let Some(text) = text {
        harness.event(egui::Event::Text(text.into()));
    }
    harness.step();
}

/// Hovering any line of a change block shows its buttons, also on the block's
/// last line, and they work without the pointer leaving the block.
#[test]
fn a_hovered_change_block_can_be_staged() {
    let mut harness = harness(working_tree(), SIZES[0]);
    assert!(harness.query_by_label("Stage hunk").is_none());
    let line = harness
        .get_all_by_label_contains("Keep the selection")
        .next();
    let line = line.expect("a changed line").rect().center();
    harness.event(egui::Event::PointerMoved(line));
    harness.run_steps(2);
    let stage = harness.get_by_label("Stage hunk").rect().center();
    // Only the buttons are aimed at, wherever they overlap a neighbour row.
    click(&mut harness, stage, 1);
    let staged = harness
        .state()
        .requests
        .try_iter()
        .any(|request| matches!(request, Request::StageHunk(..)));
    assert!(staged);
}

#[test]
fn slash_focuses_the_filter_and_escape_clears_it() {
    let mut harness = harness(working_tree(), SIZES[0]);
    // A real key press and its text arrive in the same frame.
    harness.input_mut().events.extend([
        egui::Event::Key {
            key: egui::Key::Slash,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::Text("/".into()),
    ]);
    harness.step();
    assert_eq!(harness.state().viewer.file_filter, "");
    key(&mut harness, egui::Key::S, Some("s"));
    assert_eq!(harness.state().viewer.file_filter, "s");
    assert!(!harness.state().viewer.staging_pending);
    key(&mut harness, egui::Key::Escape, None);
    assert_eq!(harness.state().viewer.file_filter, "");
}

#[test]
fn snapshots() {
    let split = || {
        let mut scene = working_tree();
        scene.viewer.settings.split = true;
        scene.viewer.settings.full = true;
        scene
    };
    let light = || {
        let mut scene = working_tree();
        scene.viewer.settings.theme = settings::Theme::Light;
        scene
    };
    // Name, scene and window size.
    type Shot = (&'static str, fn() -> Scene, (f32, f32));
    let hunk = || {
        let mut scene = working_tree();
        // As if the change block had just been reached with `n`.
        scene.viewer.change_jump = Some(true);
        scene
    };
    let scenes: [Shot; 7] = [
        ("hunk_buttons_941x700", hunk, (941.0, 700.0)),
        ("working_tree_941x1140", working_tree, SIZES[0]),
        ("working_tree_1900x1100", working_tree, SIZES[1]),
        ("working_tree_700x700", working_tree, SIZES[2]),
        ("side_by_side_full_1280x800", split, (1280.0, 800.0)),
        (
            "no_changes_941x700",
            || scene(Vec::new(), None),
            (941.0, 700.0),
        ),
        ("working_tree_light_1900x1100", light, SIZES[1]),
    ];
    // One harness at a time; report every mismatch together at the end.
    let mut results = egui_kittest::SnapshotResults::new();
    for (name, make, size) in scenes {
        let mut harness = harness(make(), size);
        harness.snapshot(name);
        results.extend_harness(&mut harness);
    }
    results.unwrap();
}
