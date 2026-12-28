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
        // What the sidebar lies on is centred there, too, if it is wide.
        .filter(|widget| widget.rect == sidebar || !widget.rect.contains_rect(sidebar))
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
    // The toolbar always has one.
    assert_eq!(harness.query_all_by_label("Stage hunk").count(), 1);
    let line = harness
        .get_all_by_label_contains("Keep the selection")
        .next();
    let line = line.expect("a changed line").rect().center();
    harness.event(egui::Event::PointerMoved(line));
    harness.run_steps(2);
    let stage = harness.get_all_by_label("Stage hunk").last();
    let stage = stage.unwrap().rect().center();
    // Only the buttons are aimed at, wherever they overlap a neighbour row.
    click(&mut harness, stage, 1);
    let staged = harness
        .state()
        .requests
        .try_iter()
        .any(|request| matches!(request, Request::StageHunk(..)));
    assert!(staged);
}

/// The toolbar acts on the selected file and the change the cursor is on.
#[test]
fn toolbar_buttons_move_and_stage() {
    let mut h = harness(working_tree(), (1280.0, 800.0));
    h.get_by_label("↓ Next").click();
    h.run_steps(2);
    let first = cursor_line(&h);
    h.get_by_label("↓ Next").click();
    h.run_steps(2);
    assert!(cursor_line(&h) > first);
    assert_eq!(staging(&h), 0);
    h.get_all_by_label("Stage hunk").next().unwrap().click();
    h.run_steps(2);
    let mut requests = h.state().requests.try_iter();
    assert!(requests.any(|request| matches!(request, Request::StageHunk(..))));
    drop(requests);
    let mut h = harness(working_tree(), (1280.0, 800.0));
    h.get_by_label("Stage file").click();
    h.run_steps(2);
    assert_eq!(staging(&h), 1);
    assert!(h.query_by_label("Staging…").is_some());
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

/// Type `keys` as a keyboard would: a key event and its text in one frame.
/// `^x` is Ctrl+X; `<name>` is a key without text.
fn type_keys(harness: &mut Harness<'_, Scene>, keys: &str) {
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        let mut modifiers = egui::Modifiers::NONE;
        let mut text = None;
        let name;
        if c == '<' {
            let end = rest.find('>').unwrap();
            name = rest[1..end].to_owned();
            rest = &rest[end + 1..];
        } else if c == '^' {
            modifiers = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
            name = rest[1..2].to_uppercase();
            rest = &rest[2..];
        } else {
            name = c.to_uppercase().to_string();
            if c.is_uppercase() || "{}?".contains(c) {
                modifiers = egui::Modifiers::SHIFT;
            }
            text = Some(egui::Event::Text(c.to_string()));
            rest = &rest[c.len_utf8()..];
        }
        // As on a US keyboard, where $ is on the key of 4.
        let key = egui::Key::from_name(if name == "$" { "4" } else { &name })
            .unwrap_or_else(|| panic!("no key {name:?}"));
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
            harness.input_mut().events.extend(text.take());
        }
        harness.step();
    }
}

fn pane(harness: &Harness<'_, Scene>) -> Pane {
    harness.state().viewer.vim.pane
}

/// The diff line the cursor of the selected file is on.
fn cursor_line(harness: &Harness<'_, Scene>) -> Option<usize> {
    let viewer = &harness.state().viewer;
    let c = viewer.comparison.as_ref().unwrap();
    let file = file_id(c, viewer.selected.unwrap());
    viewer.cursors.get(&file).map(|cursor| cursor.line)
}

fn selected_path(harness: &Harness<'_, Scene>) -> String {
    let viewer = &harness.state().viewer;
    let file = &viewer.comparison.as_ref().unwrap().files[viewer.selected.unwrap()];
    format!(
        "{}{}",
        if file.staged { "+" } else { "" },
        file.path.display()
    )
}

/// Every request that would change the index.
fn staging(harness: &Harness<'_, Scene>) -> usize {
    let requests = harness.state().requests.try_iter();
    requests
        .filter(|request| matches!(request, Request::ToggleStaging(..) | Request::StageHunk(..)))
        .count()
}

#[test]
fn ctrl_w_switches_panes_and_swallows_every_other_key() {
    let mut h = harness(working_tree(), SIZES[0]);
    assert_eq!(pane(&h), Pane::Files);
    for (keys, expected) in [
        ("^wh", Pane::Diff),
        ("^wl", Pane::Files),
        // Ctrl may stay held.
        ("^w^h", Pane::Diff),
        ("^w^l", Pane::Files),
        ("^w^w", Pane::Diff),
        ("^ww", Pane::Files),
        ("^wp", Pane::Diff),
        ("^w<ArrowRight>", Pane::Files),
        // Nothing beyond either side.
        ("^wl", Pane::Files),
    ] {
        type_keys(&mut h, keys);
        assert_eq!(pane(&h), expected, "{keys}");
    }
    // Keys that do something on their own do nothing after the prefix.
    let before = selected_path(&h);
    for keys in ["^ws", "^w<Space>", "^wx", "^wj", "^wc", "^wq", "^w/", "^w{"] {
        type_keys(&mut h, "^w");
        assert!(h.query_by_label("Ctrl+W").is_some(), "shown as pending");
        type_keys(&mut h, &keys[2..]);
        assert!(h.query_by_label("Ctrl+W").is_none(), "{keys} ends it");
    }
    // Escape cancels, and the next key works as usual.
    type_keys(&mut h, "^w<Escape>");
    assert!(h.query_by_label("Ctrl+W").is_none());
    assert_eq!(selected_path(&h), before);
    assert_eq!(staging(&h), 0);
    assert_eq!(h.state().viewer.file_filter, "");
    assert!(h.ctx.memory(|m| m.focused()).is_none());
    type_keys(&mut h, "s");
    assert_eq!(staging(&h), 1);
}

#[test]
fn a_pending_prefix_times_out() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "3^w");
    assert!(h.query_by_label("3Ctrl+W").is_some());
    // Once settled, it waits for one delayed frame instead of always drawing.
    h.run_steps(4);
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay > Duration::from_millis(100), "{delay:?}");
    // 0.25 s per step.
    h.run_steps(17);
    assert!(h.query_by_label("3Ctrl+W").is_none());
    type_keys(&mut h, "l");
    assert_eq!(pane(&h), Pane::Diff, "l alone goes into the diff");
}

#[test]
fn hjkl_in_the_file_list() {
    let mut h = harness(working_tree(), SIZES[0]);
    assert_eq!(list_row(&h), "src/app/main.rs");
    type_keys(&mut h, "jj");
    assert_eq!(list_row(&h), format!("{NESTED}component_view.rs"));
    type_keys(&mut h, "99k3G");
    assert_eq!(list_row(&h), "+src/app/");
    // h closes the folder around the file, then the one around that.
    type_keys(&mut h, "G4k");
    assert_eq!(list_row(&h), "src/app/");
    type_keys(&mut h, "j");
    assert_eq!(list_row(&h), "src/app/main.rs");
    type_keys(&mut h, "h");
    assert_eq!(list_row(&h), "src/app/");
    type_keys(&mut h, "jk");
    assert_eq!(list_row(&h), "src/app/");
    type_keys(&mut h, "hj");
    assert_eq!(list_row(&h), "README.md", "all of src is closed");
    type_keys(&mut h, "k");
    assert_eq!(list_row(&h), "src/");
    // Nothing further out to close.
    type_keys(&mut h, "hh");
    assert_eq!(list_row(&h), "src/");
    // l opens a folder, then goes into it, and from a file into the diff.
    for row in ["src/", "src/app/", "src/app/", "src/app/main.rs"] {
        type_keys(&mut h, "l");
        assert_eq!(list_row(&h), row);
        assert_eq!(pane(&h), Pane::Files);
    }
    type_keys(&mut h, "l");
    assert_eq!(pane(&h), Pane::Diff);
    assert_eq!(selected_path(&h), "src/app/main.rs");
    assert_eq!(staging(&h), 0);
}

#[test]
fn hjkl_and_braces_in_the_diff() {
    for split in [false, true] {
        let mut scene = working_tree();
        scene.viewer.settings.split = split;
        let mut h = harness(scene, (941.0, 500.0));
        type_keys(&mut h, "l");
        // On the first change (line 13), not on the fold above it.
        assert_eq!(cursor_line(&h), Some(13));
        type_keys(&mut h, "jk");
        assert_eq!(cursor_line(&h), Some(13));
        type_keys(&mut h, "gg");
        assert_eq!(cursor_line(&h), Some(0), "the first fold");
        type_keys(&mut h, "}");
        let fold = cursor_line(&h).unwrap();
        assert!(fold > 16, "the next fold: {fold}");
        type_keys(&mut h, "{");
        assert_eq!(cursor_line(&h), Some(0));
        type_keys(&mut h, "^j");
        assert_eq!(cursor_line(&h), Some(fold));
        type_keys(&mut h, "^k");
        assert_eq!(cursor_line(&h), Some(0));
        for (key, line) in [(egui::Key::J, 13), (egui::Key::J, 30), (egui::Key::K, 13)] {
            h.key_press_modifiers(egui::Modifiers::ALT, key);
            h.step();
            assert_eq!(cursor_line(&h), Some(line));
        }
        type_keys(&mut h, "gg2}2{");
        assert_eq!(cursor_line(&h), Some(0));
        type_keys(&mut h, "n");
        assert_eq!(cursor_line(&h), Some(13));
        type_keys(&mut h, "]c");
        assert_eq!(cursor_line(&h), Some(30));
        type_keys(&mut h, "[cp");
        assert_eq!(cursor_line(&h), Some(13));
        // Line 32 of the new file.
        type_keys(&mut h, "32G");
        assert_eq!(cursor_line(&h), Some(33));
        type_keys(&mut h, "G");
        assert_eq!(cursor_line(&h), Some(50));
        let offset = |h: &Harness<'_, Scene>| {
            let viewer = &h.state().viewer;
            viewer.scroll_offsets[&current_scroll_key(viewer).unwrap()]
        };
        assert!(offset(&h) > 0.0);
        type_keys(&mut h, "p");
        assert_eq!(cursor_line(&h), Some(47), "the last change");
        type_keys(&mut h, "G");
        type_keys(&mut h, "^u");
        assert!(cursor_line(&h) < Some(50));
        type_keys(&mut h, "9^u");
        assert_eq!((cursor_line(&h), offset(&h)), (Some(0), 0.0));
        // The selected file never changed, and arrows still change it.
        assert_eq!(selected_path(&h), "src/app/main.rs");
        type_keys(&mut h, "<ArrowUp>");
        assert_ne!(selected_path(&h), "src/app/main.rs");
        type_keys(&mut h, "J");
        assert_eq!(selected_path(&h), "src/app/main.rs");
        assert_eq!(pane(&h), Pane::Diff);
        assert_eq!(staging(&h), 0);
    }
}

/// `{` and `}` typed with AltGr, or arriving as text only, count once.
#[test]
fn braces_work_on_other_keyboard_layouts() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lgg}");
    let next = cursor_line(&h);
    type_keys(&mut h, "gg");
    // German Linux: AltGr+0 is the key } without modifiers.
    h.input_mut().events.extend([
        egui::Event::Key {
            key: egui::Key::CloseCurlyBracket,
            physical_key: Some(egui::Key::Num0),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::Text("}".into()),
    ]);
    h.step();
    assert_eq!(cursor_line(&h), next);
    type_keys(&mut h, "gg");
    h.input_mut().events.push(egui::Event::Text("}".into()));
    h.step();
    assert_eq!(cursor_line(&h), next);
}

#[test]
fn folds_open_from_the_keyboard_and_the_cursor_stays_in_place() {
    let mut h = harness(working_tree(), (941.0, 500.0));
    type_keys(&mut h, "l]c");
    assert_eq!(cursor_line(&h), Some(30));
    let height = |h: &Harness<'_, Scene>| {
        let viewer = &h.state().viewer;
        let c = viewer.comparison.as_ref().unwrap();
        viewer.cursors[&file_id(c, viewer.selected.unwrap())].height
    };
    // Switching layouts keeps the line, and where it is in the window.
    let before = height(&h);
    for keys in ["zR", "zM", "zR"] {
        type_keys(&mut h, keys);
        h.run_steps(2);
        assert_eq!(cursor_line(&h), Some(30), "{keys}");
        assert!((height(&h) - before).abs() < 1.0, "{keys}");
    }
    h.state_mut().viewer.settings.split = true;
    h.run_steps(2);
    assert_eq!(cursor_line(&h), Some(30));
    type_keys(&mut h, "zMgg");
    let layout = |h: &Harness<'_, Scene>| {
        let viewer = &h.state().viewer;
        let c = viewer.comparison.as_ref().unwrap();
        viewer.cursors[&file_id(c, viewer.selected.unwrap())]
            .layout
            .rows
    };
    let rows = layout(&h);
    type_keys(&mut h, "zo");
    h.run_steps(2);
    assert_eq!(layout(&h), rows + 9, "ten hidden lines replace the fold");
    assert_eq!(cursor_line(&h), Some(0));
}

#[test]
fn enter_stages_in_the_file_list_only() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "l<Enter>");
    assert_eq!(staging(&h), 0, "in the diff it unfolds");
    type_keys(&mut h, "^wl<Enter>");
    assert_eq!(staging(&h), 1);
    // The Enter that leaves the filter does not stage.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "/readme<Enter>");
    assert_eq!(staging(&h), 0);
    type_keys(&mut h, "<Enter>");
    assert_eq!(staging(&h), 1);
    // On a closed folder, it stages the folder and not just the file shown.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "hh<Enter>");
    assert_eq!(staged_paths(&h).len(), 2);
}

#[test]
fn yy_copies_lines() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lyy");
    assert!(h.query_by_label("Copied line").is_some());
    type_keys(&mut h, "3yy");
    assert!(h.query_by_label("Copied 3 lines").is_some());
    // A fold has no text, and copying stops at the next one.
    type_keys(&mut h, "G9yy");
    assert!(h.query_by_label("Copied 9 lines").is_none());
}

/// The text put on the clipboard by the last frames, after typing `keys`.
fn copied(harness: &mut Harness<'_, Scene>, keys: &str) -> String {
    let mut text = String::new();
    for key in keys.chars() {
        type_keys(harness, &key.to_string());
        text.extend(clipboard(harness));
    }
    text
}

fn clipboard(harness: &Harness<'_, Scene>) -> Option<String> {
    let commands = &harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn v_selects_and_copies_characters() {
    let mut h = harness(working_tree(), SIZES[0]);
    // On the removed line `    viewer.redraw(0);`, from its first word.
    assert_eq!(copied(&mut h, "lvey"), "viewer");
    assert!(h.query_by_label("Copied selection").is_some());
    assert!(h.state().viewer.visual.is_none());
    // The cursor went back to where the text starts.
    assert_eq!(copied(&mut h, "v2ly"), "vie");
    assert_eq!(copied(&mut h, "vwwoy"), "viewer.r");
    assert_eq!(copied(&mut h, "v0y"), "    v");
    assert_eq!(copied(&mut h, "v$y"), "    viewer.redraw(0);");
    // Over lines; `$` keeps to the line ends.
    assert_eq!(
        copied(&mut h, "v$jy"),
        "    viewer.redraw(0);\n    viewer.redraw_all(0, true);"
    );
    // Upwards from the other end.
    assert_eq!(
        copied(&mut h, "jv0oky"),
        "  viewer.redraw(0);\n ".trim_start_matches("  ")
    );
    assert_eq!(staging(&h), 0);
}

#[test]
fn capital_v_selects_and_copies_lines() {
    let mut h = harness(working_tree(), SIZES[0]);
    let lines = "    viewer.redraw(0);\n    viewer.redraw_all(0, true);";
    assert_eq!(copied(&mut h, "lVjy"), lines);
    assert!(h.query_by_label("Copied 2 lines").is_some());
    assert_eq!(cursor_line(&h), Some(13));
    // `v` and `V` turn into each other; the same key again stops.
    assert_eq!(copied(&mut h, "vjVy"), lines);
    type_keys(&mut h, "Vjv");
    assert_eq!(
        h.state().viewer.visual.as_ref().map(|v| v.kind),
        Some(visual::Kind::Chars)
    );
    type_keys(&mut h, "v");
    assert!(h.state().viewer.visual.is_none());
    assert_eq!(cursor_line(&h), Some(14), "the cursor stays");
    // A fold is copied with the lines it hides.
    let all = copied(&mut h, "ggVGy");
    assert_eq!(all.lines().count(), sample_diff().rows.len());
    // From the file list, too, and it does not matter how fast one types.
    let mut h = harness(working_tree(), SIZES[0]);
    use egui::Key;
    type_at_once(
        &mut h,
        &[
            (Key::V, true, "V"),
            (Key::J, false, "j"),
            (Key::Y, false, "y"),
        ],
    );
    assert_eq!(pane(&h), Pane::Diff);
    assert!(h.query_by_label("Copied 2 lines").is_some());
}

#[test]
fn selecting_side_by_side_stays_on_one_side() {
    let split = || {
        let mut scene = working_tree();
        scene.viewer.settings.split = true;
        harness(scene, SIZES[1])
    };
    let mut h = split();
    assert_eq!(
        copied(&mut h, "lVjy"),
        "    viewer.redraw_all(0, true);\n    // Keep the selection in view."
    );
    // Clicking the old code selects there.
    let mut h = split();
    let old = h.get_by_label_contains("viewer.redraw(0)").rect();
    click(&mut h, old.left_center() + egui::vec2(3.0, 0.0), 1);
    h.step();
    assert_eq!(copied(&mut h, "Vy"), "    viewer.redraw(0);");
}

#[test]
fn a_selection_ends_and_never_stages() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lvsx< >J<Tab>".replace("< >", " ").as_str());
    assert_eq!(staging(&h), 0);
    assert_eq!(selected_path(&h), "src/app/main.rs");
    assert!(h.state().viewer.visual.is_some());
    // Arrow keys extend it instead of changing the file.
    type_keys(&mut h, "<Down>");
    assert_eq!(selected_path(&h), "src/app/main.rs");
    assert_eq!(cursor_line(&h), Some(14));
    // Escape first drops an unfinished command, then the selection.
    type_keys(&mut h, "3<Escape>");
    assert!(h.state().viewer.visual.is_some());
    type_keys(&mut h, "<Escape>");
    assert!(h.state().viewer.visual.is_none());
    // So do the file list, another file and the mouse.
    type_keys(&mut h, "v^wl");
    assert!(h.state().viewer.visual.is_none());
    type_keys(&mut h, "V");
    let line = h.get_all_by_label_contains("Keep the selection").next();
    let line = line.expect("a changed line").rect();
    click(&mut h, line.left_center() + egui::vec2(3.0, 0.0), 1);
    h.step();
    assert!(h.state().viewer.visual.is_none());
}

#[test]
fn v_starts_at_the_clicked_character_and_ctrl_c_copies() {
    for wrap in [false, true] {
        let mut scene = working_tree();
        scene.viewer.settings.wrap = wrap;
        let mut h = harness(scene, SIZES[0]);
        let line = h.get_by_label_contains("redraw_all(0").rect();
        let glyph = line.width() / "    viewer.redraw_all(0, true);".len() as f32;
        // The r of redraw_all.
        click(
            &mut h,
            line.left_center() + egui::vec2(11.5 * glyph, 0.0),
            1,
        );
        h.step();
        type_keys(&mut h, "ve");
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(clipboard(&h).as_deref(), Some("redraw_all"), "{wrap}");
        assert!(h.state().viewer.visual.is_none());
    }
}

#[test]
fn a_selection_survives_lines_added_above_it() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lVj");
    let mut diff = sample_diff();
    let mut line = diff.rows[0].clone();
    line.text = "// new first line".into();
    line.kind = LineKind::Added;
    line.old = None;
    diff.rows.insert(0, line);
    for row in &mut diff.rows[1..] {
        row.new = row.new.map(|new| new + 1);
    }
    let prepared = Arc::new(Prepared::new(diff));
    h.state_mut().viewer.cache.insert(2, Ok(prepared));
    h.step();
    assert_eq!(
        copied(&mut h, "y"),
        "    viewer.redraw(0);\n    viewer.redraw_all(0, true);"
    );
}

#[test]
fn selecting_scrolls_sideways_to_the_cursor() {
    for split in [false, true] {
        let mut diff = sample_diff();
        diff.rows[13].text = format!("start {}end", "x".repeat(400));
        diff.rows[14].text = diff.rows[13].text.clone();
        let mut scene = working_tree();
        scene.viewer.settings.split = split;
        scene
            .viewer
            .cache
            .insert(2, Ok(Arc::new(Prepared::new(diff))));
        let mut h = harness(scene, SIZES[0]);
        type_keys(&mut h, "lv$");
        h.run_steps(3);
        assert!(h.state().viewer.code_scroll_x > 1000.0, "{split}");
        type_keys(&mut h, "0");
        h.run_steps(3);
        assert_eq!(h.state().viewer.code_scroll_x, 0.0, "{split}");
    }
}

/// Show `diff` for the selected file, as after a refresh.
fn read_again(harness: &mut Harness<'_, Scene>, diff: FileDiff) {
    let prepared = Arc::new(Prepared::new(diff));
    let index = harness.state().viewer.selected.unwrap();
    let cache = &mut harness.state_mut().viewer.cache;
    cache.insert(index, Ok(prepared));
    harness.step();
}

/// A diff of `lines`, numbered on both sides.
fn diff_of(lines: &[(LineKind, &str)]) -> FileDiff {
    let (mut old, mut new) = (0, 0);
    let rows = lines
        .iter()
        .map(|&(kind, text)| {
            let on_old = matches!(kind, LineKind::Context | LineKind::Removed);
            let on_new = matches!(kind, LineKind::Context | LineKind::Added);
            old += usize::from(on_old);
            new += usize::from(on_new);
            git::DiffLine {
                old: on_old.then_some(old),
                new: on_new.then_some(new),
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

fn showing(diff: FileDiff, split: bool, wrap: bool) -> Harness<'static, Scene> {
    let mut scene = working_tree();
    scene.viewer.settings.split = split;
    scene.viewer.settings.wrap = wrap;
    let prepared = Arc::new(Prepared::new(diff));
    scene.viewer.cache.insert(2, Ok(prepared));
    harness(scene, SIZES[0])
}

#[test]
fn a_selection_keeps_its_side_when_the_view_changes() {
    let added = "    viewer.redraw_all(0, true);\n    // Keep the selection in view.";
    for from_split in [false, true] {
        let mut scene = working_tree();
        scene.viewer.settings.split = from_split;
        let mut h = harness(scene, SIZES[0]);
        type_keys(&mut h, if from_split { "lVj" } else { "ljVj" });
        h.state_mut().viewer.settings.split = !from_split;
        h.run_steps(3);
        assert_eq!(copied(&mut h, "y"), added, "{from_split}");
    }
}

#[test]
fn a_selection_in_unfolded_lines_survives_an_edit() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lgg<Enter>jjjV");
    let mut diff = sample_diff();
    let text = diff.rows[3].text.clone();
    diff.rows.last_mut().unwrap().text = "} // edited".into();
    read_again(&mut h, diff.clone());
    assert_eq!(copied(&mut h, "y"), text);
    // The lines stay unfolded.
    assert_eq!(cursor_line(&h), Some(3));
    assert_eq!(copied(&mut h, "Vy"), text);
    // Lines that were only shown because of a change nearby are not folded
    // away from under the selection either.
    let mut h = harness(working_tree(), SIZES[0]);
    let text = copied(&mut h, "lkkVjy");
    type_keys(&mut h, "Vj");
    for line in 13..16 {
        diff.rows[line].kind = LineKind::Context;
    }
    read_again(&mut h, diff);
    assert_eq!(text.lines().count(), 2);
    assert_eq!(copied(&mut h, "y"), text);
}

#[test]
fn the_moving_end_follows_its_side_when_lines_pair_up_anew() {
    use LineKind::*;
    let mut lines = vec![
        (Context, "c"),
        (Removed, "old a"),
        (Removed, "old b"),
        (Added, "x"),
        (Added, "y"),
        (Context, "z"),
    ];
    let mut h = showing(diff_of(&lines), true, false);
    type_keys(&mut h, "lggjVj");
    lines.insert(3, (Added, "w"));
    read_again(&mut h, diff_of(&lines));
    assert_eq!(copied(&mut h, "y"), "x\ny");
}

#[test]
fn holding_y_or_escape_acts_once() {
    let mut h = harness(working_tree(), SIZES[0]);
    let hold = |h: &mut Harness<'_, Scene>, key: egui::Key| {
        let mut texts = Vec::new();
        for _ in 0..4 {
            h.input_mut().events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
            texts.extend(clipboard(h));
        }
        texts
    };
    type_keys(&mut h, "lkVjj");
    assert_eq!(hold(&mut h, egui::Key::Y).len(), 1);
    h.state_mut().viewer.file_filter = "main".into();
    type_keys(&mut h, "V");
    hold(&mut h, egui::Key::Escape);
    assert!(h.state().viewer.visual.is_none());
    assert_eq!(h.state().viewer.file_filter, "main");
}

#[test]
fn copying_nothing_leaves_the_clipboard_alone() {
    use LineKind::*;
    let lines = [(Context, "a"), (Added, "b"), (Note, "\\ No newline")];
    for split in [false, true] {
        let mut h = showing(diff_of(&lines), split, false);
        type_keys(&mut h, "lGVy");
        assert_eq!(clipboard(&h), None, "{split}");
        assert!(h.query_by_label("Nothing to copy here").is_some());
    }
}

#[test]
fn a_selection_ends_when_there_is_no_code_any_more() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lV");
    let binary = FileDiff {
        rows: Vec::new(),
        summary: Some("Binary files differ".into()),
    };
    read_again(&mut h, binary);
    assert!(h.state().viewer.visual.is_none());
    // Nor is anything else selected when the file is deleted.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "ljVj");
    let mut deleted = sample_diff();
    deleted.rows.retain(|line| line.kind != LineKind::Added);
    for line in &mut deleted.rows {
        (line.kind, line.new) = (LineKind::Removed, None);
    }
    read_again(&mut h, deleted);
    assert!(h.state().viewer.visual.is_none());
    // While loading, Escape still works.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "lV");
    h.state_mut().viewer.cache.clear();
    type_keys(&mut h, "<Escape>");
    assert!(h.state().viewer.visual.is_none());
}

#[test]
fn the_end_of_a_tall_wrapped_line_comes_into_view() {
    let long = "ab ".repeat(3000);
    let mut h = showing(diff_of(&[(LineKind::Added, &long)]), false, true);
    let offset = |h: &Harness<'_, Scene>| {
        let offsets = &h.state().viewer.scroll_offsets;
        offsets.values().copied().fold(0.0, f32::max)
    };
    type_keys(&mut h, "lv$");
    h.run_steps(3);
    assert!(offset(&h) > 100.0, "{}", offset(&h));
    type_keys(&mut h, "0");
    h.run_steps(3);
    assert_eq!(offset(&h), 0.0);
    // Reading on by line still works.
    type_keys(&mut h, "j");
    assert!(offset(&h) > 0.0);
}

#[test]
fn the_clicked_character_is_found_again_after_an_edit() {
    let edited = || {
        let mut diff = sample_diff();
        let mut line = diff.rows[0].clone();
        (line.text, line.kind, line.old) = ("// new".into(), LineKind::Added, None);
        diff.rows.insert(0, line);
        for row in &mut diff.rows[1..] {
            row.new = row.new.map(|new| new + 1);
        }
        diff
    };
    for (keys, expected) in [("vey", "redraw_all"), ("kvey", "viewer")] {
        let mut h = harness(working_tree(), SIZES[0]);
        let line = h.get_by_label_contains("redraw_all(0").rect();
        let glyph = line.width() / 31.0;
        click(
            &mut h,
            line.left_center() + egui::vec2(11.5 * glyph, 0.0),
            1,
        );
        h.step();
        read_again(&mut h, edited());
        assert_eq!(copied(&mut h, keys), expected);
    }
}

#[test]
fn a_clicked_line_cut_off_by_the_edge_is_the_one_selected() {
    let texts: Vec<_> = (0..200).map(|n| format!("line {n}")).collect();
    let lines: Vec<_> = texts
        .iter()
        .map(|text| (LineKind::Added, text.as_str()))
        .collect();
    let mut cut_off = 0;
    // On its text and to the right of it, where egui does not scroll.
    let cases = [(3.0, "Vy"), (300.0, "Vy"), (300.0, "v0y")];
    for (height, (x, keys)) in (600..620).flat_map(|h| cases.map(|case| (h, case))) {
        let mut scene = working_tree();
        let prepared = Arc::new(Prepared::new(diff_of(&lines)));
        scene.viewer.cache.insert(2, Ok(prepared));
        let mut h = harness(scene, (941.0, height as f32));
        type_keys(&mut h, "lgg");
        let viewer = &h.state().viewer;
        let pitch = CODE_ROW_HEIGHT + h.ctx.style().spacing.item_spacing.y;
        let row = (viewer.code_height / pitch) as usize;
        let first = h.get_by_label("line 0").rect();
        let text = h.get_by_label(&format!("line {row}")).rect();
        // Its first pixels, whatever is left of it.
        let shown = viewer.code_height - row as f32 * pitch;
        if shown < 6.0 {
            continue;
        }
        cut_off += usize::from(shown < CODE_ROW_HEIGHT);
        assert!(text.top() > first.top());
        click(&mut h, text.left_top() + egui::vec2(x, 4.0), 1);
        h.run_steps(10);
        let text = copied(&mut h, keys);
        assert_eq!(text, format!("line {row}"), "{height} {x} {keys}");
    }
    assert!(cut_off > 3);
}

#[test]
fn j_and_clicks_reach_a_line_taller_than_the_view() {
    let long = "ab ".repeat(3000);
    let lines = [
        (LineKind::Added, "a"),
        (LineKind::Added, "mid"),
        (LineKind::Added, &long),
        (LineKind::Added, "end"),
    ];
    let mut h = showing(diff_of(&lines), false, true);
    type_keys(&mut h, "lggjj");
    assert_eq!(cursor_line(&h), Some(2));
    type_keys(&mut h, "gg");
    let text = h.get_by_label_contains("ab ab").rect();
    click(&mut h, text.left_top() + egui::vec2(3.0, 100.0), 1);
    h.run_steps(5);
    assert_eq!(copied(&mut h, "Vy"), long);
}

#[test]
fn a_selection_stays_put_among_lines_with_the_same_text() {
    use LineKind::*;
    for kind in [Context, Removed] {
        let names: Vec<_> = (0..8).map(|n| format!("fn f{n}() {{")).collect();
        let mut lines = vec![(Added, "first")];
        for name in &names {
            lines.extend([(kind, name.as_str()), (kind, "    body();"), (kind, "}")]);
            lines.push((kind, ""));
        }
        for (keys, added) in [("Vjj", 1), ("Vjj", 4), ("Vkk", 1), ("Vkk", 4)] {
            let mut h = showing(diff_of(&lines), false, false);
            h.state_mut().viewer.settings.full = true;
            // The fifth function, or the end of the third to the fourth.
            type_keys(&mut h, "lgg17j");
            type_keys(&mut h, keys);
            let selection = |h: &mut Harness<'_, Scene>| copied(h, "y");
            let mut same = showing(diff_of(&lines), false, false);
            same.state_mut().viewer.settings.full = true;
            type_keys(&mut same, "lgg17j");
            type_keys(&mut same, keys);
            let expected = selection(&mut same);
            assert_eq!(expected.lines().count(), 3);
            let mut edited = vec![(Added, "new"); added];
            edited.extend(&lines);
            read_again(&mut h, diff_of(&edited));
            assert_eq!(selection(&mut h), expected, "{kind:?} {keys} {added}");
        }
    }
}

/// Hunk keys only ever act on the change the cursor is on.
#[test]
fn x_stages_the_change_under_the_cursor_and_h_never_does() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "hlhh");
    assert_eq!(staging(&h), 0, "h no longer stages");
    let mut h = harness(working_tree(), SIZES[0]);
    // On the first fold: other changes are in view, but none is meant.
    type_keys(&mut h, "lgghx");
    assert_eq!(staging(&h), 0);
    type_keys(&mut h, "3x");
    assert_eq!(staging(&h), 0);
    type_keys(&mut h, "nnjx");
    let block = h.state().requests.try_iter().find_map(|r| match r {
        Request::StageHunk(.., block) => Some(block),
        _ => None,
    });
    assert_eq!(block, Some(30..33), "the second change");
    // Holding the key down does not go on to the next.
    let mut h = harness(working_tree(), SIZES[0]);
    let mut presses = 0;
    for _ in 0..3 {
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false, // egui fills this in
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.state_mut().viewer.staging_pending = false;
        presses += staging(&h);
    }
    assert_eq!(presses, 1);
}

#[test]
fn keys_type_into_the_filter_and_enter_and_escape_leave_it() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "l/");
    type_keys(&mut h, "hjklxgG{}?s");
    assert_eq!(h.state().viewer.file_filter, "hjklxgG{}?s");
    assert_eq!(staging(&h), 0);
    assert!(!h.state().viewer.show_shortcuts);
    // Ctrl+W deletes a word, as in Vim's insert mode.
    type_keys(&mut h, "^w^w^w^w");
    assert_eq!(h.state().viewer.file_filter, "");
    assert_eq!(pane(&h), Pane::Diff, "still where it was");
    type_keys(&mut h, "readme<Enter>");
    assert_eq!(pane(&h), Pane::Files);
    assert_eq!(selected_path(&h), "README.md", "the first match");
    // Keys work again; Escape drops the kept filter.
    type_keys(&mut h, "kj");
    assert_eq!(h.state().viewer.file_filter, "readme");
    type_keys(&mut h, "<Escape>");
    assert_eq!(h.state().viewer.file_filter, "");
    type_keys(&mut h, "/zzz<Escape>k");
    assert_eq!(h.state().viewer.file_filter, "");
    assert_ne!(selected_path(&h), "README.md");
}

#[test]
fn staging_under_a_filter_never_moves_on_to_a_hidden_file() {
    for (keys, next) in [("/main<Enter>jx", None), ("/src<Enter>gg4js", Some("src/"))] {
        let mut h = harness(working_tree(), SIZES[0]);
        type_keys(&mut h, keys);
        let viewer = &h.state().viewer;
        assert!(viewer.staging_pending, "{keys}");
        let advance = viewer.advance_to.as_ref();
        assert!(
            advance.is_none_or(|(path, _)| next.is_some_and(|next| path.starts_with(next))),
            "{keys}: {advance:?}"
        );
    }
}

/// Send `keys` in a single frame, as when typing during a slow one.
fn type_at_once(harness: &mut Harness<'_, Scene>, keys: &[(egui::Key, bool, &str)]) {
    for &(key, shift, text) in keys {
        harness.input_mut().events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                shift,
                ..Default::default()
            },
        });
        if !text.is_empty() {
            harness
                .input_mut()
                .events
                .push(egui::Event::Text(text.into()));
        }
    }
    harness.run_steps(4);
}

#[test]
fn keys_of_one_frame_act_in_the_order_typed() {
    use egui::Key;
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "l");
    // x acts on the first change, not on where n or J lead.
    type_at_once(
        &mut h,
        &[
            (Key::X, false, "x"),
            (Key::N, false, "n"),
            (Key::J, true, "J"),
        ],
    );
    let staged = h.state().requests.try_iter().find_map(|r| match r {
        Request::StageHunk(_, _, index, _, block) => Some((index, block)),
        _ => None,
    });
    assert_eq!(staged, Some((2, 13..16)));
    assert_ne!(h.state().viewer.selected, Some(2), "J still counts");
}

#[test]
fn text_typed_before_escape_never_runs_as_commands() {
    use egui::Key;
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "l/");
    type_at_once(
        &mut h,
        &[
            (Key::S, false, "s"),
            (Key::X, false, "x"),
            (Key::Escape, false, ""),
            (Key::J, false, "j"),
        ],
    );
    assert_eq!(staging(&h), 0);
    assert_eq!(h.state().viewer.file_filter, "");
    assert_eq!(
        pane(&h),
        Pane::Diff,
        "Escape goes back to where / came from"
    );
    assert_eq!(cursor_line(&h), Some(14), "j came after Escape");
    // Typing over a kept filter replaces it.
    type_keys(&mut h, "/main<Enter>/guide<Enter>");
    assert_eq!(h.state().viewer.file_filter, "guide");
}

#[test]
fn staging_keys_leave_hidden_files_alone() {
    // In a closed folder.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "hx");
    assert_eq!(staging(&h), 0);
    // Tab stays within the filter, here without another section.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "/guide<Enter><Tab>");
    assert_eq!(selected_path(&h), "+docs/guide.md");
}

#[test]
fn the_last_file_of_a_section_is_not_toggled_back_by_accident() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "/guide<Enter>s");
    assert_eq!(staging(&h), 1);
    // As after the refresh: the view followed the file to Unstaged.
    let viewer = &mut h.state_mut().viewer;
    viewer.staging_pending = false;
    let mut c = (**viewer.comparison.as_ref().unwrap()).clone();
    c.files[1].staged = false;
    viewer.tree = Tree::new(&c, false);
    viewer.staged_tree = Tree::new(&c, true);
    viewer.comparison = Some(Arc::new(c));
    type_keys(&mut h, "s");
    assert_eq!(staging(&h), 0, "only a warning");
    type_keys(&mut h, "s");
    assert_eq!(staging(&h), 1);
}

#[test]
fn moving_on_or_failing_calls_off_the_step_to_the_next_file() {
    let file = (std::path::PathBuf::from("src/app/main.rs"), false);
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "s");
    assert!(h.state().viewer.advance_to.is_some());
    type_keys(&mut h, "jj");
    let here = h.state().viewer.selected_key();
    let viewer = &mut h.state_mut().viewer;
    assert_eq!(viewer.advance_to, None);
    let changed = viewer.comparison.as_ref().unwrap().files[2].clone();
    viewer.accept(Event::Staging(viewer.generation, changed, Ok(())));
    assert_eq!(viewer.follow_file, here, "the refresh stays on this file");

    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "s");
    let viewer = &mut h.state_mut().viewer;
    let failed = Err("index locked".into());
    viewer.accept(Event::HunkStaging(viewer.generation, file, failed));
    assert_eq!(viewer.advance_to, None);
}

/// The window layer turns Ctrl+Shift+C into a copy command.
#[test]
fn ctrl_shift_c_copies_the_path() {
    let mut h = harness(working_tree(), SIZES[0]);
    h.event_modifiers(
        egui::Event::Copy,
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
    );
    h.step();
    h.run_steps(1);
    assert!(h.query_by_label("Copied path").is_some());
}

#[test]
fn clicking_a_pane_focuses_it() {
    let mut h = harness(working_tree(), SIZES[0]);
    let line = h.get_all_by_label_contains("Keep the selection").nth(1);
    let line = line.expect("a changed line").rect().center();
    click(&mut h, line, 1);
    h.step();
    assert_eq!(pane(&h), Pane::Diff);
    assert_eq!(cursor_line(&h), Some(32));
    let sidebar = panel_rect(&h.ctx, "files");
    click(&mut h, sidebar.center_bottom() - egui::vec2(0.0, 40.0), 1);
    assert_eq!(pane(&h), Pane::Files);
    // Scrolling with the wheel takes the cursor along.
    let mut h = harness(working_tree(), (941.0, 500.0));
    type_keys(&mut h, "lgg");
    h.event(egui::Event::PointerMoved(egui::pos2(300.0, 400.0)));
    for _ in 0..20 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -100.0),
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    assert!(cursor_line(&h) > Some(10), "{:?}", cursor_line(&h));
}

#[test]
fn the_shortcut_list_fits_and_blocks_other_keys() {
    for size in SIZES {
        let mut h = harness(working_tree(), size);
        type_keys(&mut h, "?");
        h.run_steps(2);
        let title = h.get_by_label("Keyboard shortcuts").rect();
        assert!(title.top() >= 0.0, "{size:?}");
        type_keys(&mut h, "sxj");
        assert_eq!(staging(&h), 0);
        assert_eq!(selected_path(&h), "src/app/main.rs");
        type_keys(&mut h, "<Escape>");
        h.run_steps(2);
        assert!(h.query_by_label("Keyboard shortcuts").is_none());
    }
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
        scene.viewer.motions = vec![cursor::Motion::Changes(1)];
        scene
    };
    // The keyboard is in the diff, on a line below the first change.
    let diff_focused = || {
        let mut scene = working_tree();
        scene.viewer.vim.pane = Pane::Diff;
        scene.viewer.motions = vec![cursor::Motion::Top(Some(18))];
        scene
    };
    let help = || {
        let mut scene = working_tree();
        scene.viewer.show_shortcuts = true;
        scene
    };
    let scenes: [Shot; 9] = [
        ("diff_focused_941x700", diff_focused, (941.0, 700.0)),
        ("shortcuts_1280x800", help, (1280.0, 800.0)),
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
    for (name, light, keys) in [
        ("visual_chars_941x700", false, "l3gg10jvjjjww"),
        ("visual_lines_941x700", false, "lkVjjj"),
        ("visual_light_941x700", true, "lvjje"),
    ] {
        let mut scene = working_tree();
        if light {
            scene.viewer.settings.theme = settings::Theme::Light;
        }
        let mut harness = harness(scene, (941.0, 700.0));
        type_keys(&mut harness, keys);
        harness.run_steps(4);
        harness.snapshot(name);
        results.extend_harness(&mut harness);
    }
    for (name, make, size) in scenes {
        let mut harness = harness(make(), size);
        harness.snapshot(name);
        results.extend_harness(&mut harness);
    }
    results.unwrap();
}

/// The row the cursor of the file list is on: folders end in a slash, and
/// staged ones start with a plus.
fn list_row(h: &Harness<'_, Scene>) -> String {
    match h.state().viewer.list_cursor(&h.ctx) {
        Some(sidebar::ListRow::Folder((staged, path))) => {
            format!("{}{}/", if staged { "+" } else { "" }, path.display())
        }
        Some(sidebar::ListRow::File(_)) => selected_path(h),
        None => String::new(),
    }
}

const NESTED: &str = "src/ui/widgets/deeply/nested/folder/structure/";

#[test]
fn the_list_cursor_stops_on_folders() {
    let rows = [
        "+docs/".to_owned(),
        "+docs/guide.md".into(),
        "+src/app/".into(),
        "+src/app/main.rs".into(),
        "assets/".into(),
        LONG_NAME.into(),
        "old/".into(),
        "old/removed.txt".into(),
        "src/".into(),
        "src/app/".into(),
        "src/app/main.rs".into(),
        NESTED.into(),
        format!("{NESTED}component_view.rs"),
        "README.md".into(),
    ];
    for (down, up) in [("j", "k"), ("<ArrowDown>", "<ArrowUp>")] {
        let mut h = harness(working_tree(), SIZES[0]);
        type_keys(&mut h, "gg");
        for row in &rows {
            assert_eq!(&list_row(&h), row);
            type_keys(&mut h, down);
        }
        // Nothing beyond the last row, nor beyond the first one.
        for row in rows.iter().rev() {
            assert_eq!(&list_row(&h), row);
            type_keys(&mut h, up);
        }
        assert_eq!(list_row(&h), rows[0]);
        type_keys(&mut h, "4j");
        assert_eq!(list_row(&h), rows[4]);
        // The diff keeps showing the file passed last.
        assert_eq!(selected_path(&h), "+docs/guide.md");
        type_keys(&mut h, "G");
        assert_eq!(list_row(&h), "README.md");
        assert_eq!(staging(&h), 0);
    }
    // J and K pass over folders, and so do the arrows in the diff.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "ggJ");
    assert_eq!(list_row(&h), "+docs/guide.md");
    type_keys(&mut h, "J");
    assert_eq!(list_row(&h), "+src/app/main.rs");
    type_keys(&mut h, "jK");
    assert_eq!(list_row(&h), "+src/app/main.rs");
    type_keys(&mut h, "^wh<ArrowDown>");
    assert_eq!(selected_path(&h), LONG_NAME);
    // A flat list has no folders.
    h.state_mut().viewer.settings.flat_list = true;
    type_keys(&mut h, "^wlggj");
    assert_eq!(list_row(&h), "+src/app/main.rs");
}

#[test]
fn tab_folds_the_folder_under_the_cursor() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "kk");
    assert_eq!(list_row(&h), "src/");
    type_keys(&mut h, "<Tab>j");
    assert_eq!(list_row(&h), "README.md", "all of src is closed");
    type_keys(&mut h, "k");
    assert_eq!(list_row(&h), "src/");
    type_keys(&mut h, "<Tab>j");
    assert_eq!(list_row(&h), "src/app/");
    assert!(h.ctx.memory(|m| m.focused()).is_none());
    // Folding around the cursor from the outside takes it along.
    type_keys(&mut h, "<Tab>");
    assert_eq!(list_row(&h), "src/app/");
    type_keys(&mut h, "h");
    assert_eq!(list_row(&h), "src/");
    type_keys(&mut h, "lllll");
    assert_eq!(list_row(&h), "src/app/main.rs");
    assert_eq!(pane(&h), Pane::Diff);
    // On a file, it goes to the other section as before.
    type_keys(&mut h, "^wl<Tab>");
    assert_eq!(list_row(&h), "+docs/guide.md");
    // Matching folders stay open while filtering.
    type_keys(&mut h, "/nested<Enter>k<Tab>");
    assert_eq!(list_row(&h), NESTED);
    assert!(
        h.query_by_label("Folders stay open while filtering")
            .is_some()
    );
    assert_eq!(staging(&h), 0);
}

fn staged_paths(h: &Harness<'_, Scene>) -> Vec<String> {
    let requests = h.state().requests.try_iter();
    let mut paths: Vec<_> = requests
        .filter_map(|request| match request {
            Request::ToggleStaging(_, _, files) => Some(files),
            _ => None,
        })
        .flatten()
        .map(|file| file.path.display().to_string())
        .collect();
    paths.sort();
    paths
}

#[test]
fn enter_stages_the_folder_under_the_cursor() {
    let nested = format!("{NESTED}component_view.rs");
    for key in ["<Enter>", "<Space>", "s"] {
        let mut h = harness(working_tree(), SIZES[0]);
        type_keys(&mut h, &format!("kk{key}{key}"));
        assert_eq!(staged_paths(&h), ["src/app/main.rs", nested.as_str()]);
        // On to the row after everything in it.
        let viewer = &h.state().viewer;
        assert_eq!(viewer.folder_after, Some(None));
        assert_eq!(viewer.advance_to, Some(("README.md".into(), false)));
    }
    // To the next folder, while the diff stays on the file shown.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "gg4j<Enter>");
    assert_eq!(staged_paths(&h), [LONG_NAME]);
    let viewer = &mut h.state_mut().viewer;
    assert_eq!(viewer.folder_after, Some(Some((false, "old".into()))));
    let file = viewer.comparison.as_ref().unwrap().files[4].clone();
    viewer.accept(Event::Staging(viewer.generation, file, Ok(())));
    assert_eq!(viewer.follow_file, Some(("src/app/main.rs".into(), false)));
    // Only what the filter shows, and never a change of the hidden diff.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "/main<Enter>gg2jx");
    assert_eq!(list_row(&h), "src/");
    assert_eq!(staging(&h), 0);
    type_keys(&mut h, "<Enter>");
    assert_eq!(staged_paths(&h), ["src/app/main.rs"]);
    // In the diff, the keys act on its file whatever the list is on.
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "kk^wh<Space>");
    assert_eq!(staged_paths(&h), ["src/app/main.rs"]);
}

#[test]
fn clicking_a_folder_puts_the_cursor_on_it() {
    let mut h = harness(working_tree(), SIZES[0]);
    let id = |path: &str| {
        let repo = std::path::PathBuf::from(REPO);
        egui::Id::new(("sidebar_dir", &repo, false, std::path::Path::new(path))).with("row")
    };
    let at = h.ctx.read_response(id("old")).unwrap().rect.center();
    click(&mut h, at, 1);
    h.step();
    assert_eq!(list_row(&h), "old/");
    assert_eq!(selected_path(&h), "src/app/main.rs");
    // And back on the file shown, although the selection does not change.
    let row = ("sidebar_file", REPO, false, "src/app/main.rs");
    let row = egui::Id::new((
        row.0,
        &std::path::PathBuf::from(row.1),
        row.2,
        &std::path::PathBuf::from(row.3),
    ));
    let at = h.ctx.read_response(row).unwrap().rect.center();
    click(&mut h, at, 1);
    h.step();
    assert_eq!(list_row(&h), "src/app/main.rs");
}

/// Take over a refresh in which `moved` files are in the other section.
fn refresh_with(h: &mut Harness<'_, Scene>, moved: &[&str]) {
    let viewer = &mut h.state_mut().viewer;
    let mut c = (**viewer.comparison.as_ref().unwrap()).clone();
    for file in &mut c.files {
        if moved.contains(&file.path.to_str().unwrap()) && !file.staged {
            file.staged = true;
        }
    }
    let first = (0..c.files.len()).find(|&i| moved.contains(&c.files[i].path.to_str().unwrap()));
    let file = c.files[first.unwrap()].clone();
    let before = differ::git::ChangedFile {
        staged: false,
        ..file
    };
    viewer.accept(Event::Staging(viewer.generation, before, Ok(())));
    let selected = viewer.selected_key();
    let index = viewer
        .advance_to
        .as_ref()
        .and_then(|key| find_exact(&c, key))
        .or_else(|| find_file(&c, viewer.follow_file.as_ref()?));
    let diff = Prepared::new(FileDiff {
        rows: Vec::new(),
        summary: None,
    });
    let result = RefreshResult {
        comparison: Arc::new(c),
        selected: index.map(|index| (index, Arc::new(diff))),
        refs: Default::default(),
        snapshot: Default::default(),
        history: None,
        branches_on_history_error: None,
    };
    viewer.accept(Event::Refreshed(viewer.generation, selected, Ok(result)));
    h.run_steps(2);
}

#[test]
fn staging_folders_one_after_the_other() {
    let mut h = harness(working_tree(), SIZES[0]);
    type_keys(&mut h, "gg4j<Enter>");
    assert_eq!(staged_paths(&h), [LONG_NAME]);
    refresh_with(&mut h, &[LONG_NAME]);
    assert_eq!(list_row(&h), "old/", "on to the next folder");
    assert_eq!(selected_path(&h), "src/app/main.rs", "the diff stays");
    type_keys(&mut h, "<Enter>");
    assert_eq!(staged_paths(&h), ["old/removed.txt"]);
    refresh_with(&mut h, &["old/removed.txt"]);
    assert_eq!(list_row(&h), "src/");
    type_keys(&mut h, "<Enter>");
    let nested = format!("{NESTED}component_view.rs");
    assert_eq!(staged_paths(&h), ["src/app/main.rs", nested.as_str()]);
    refresh_with(&mut h, &["src/app/main.rs", &nested]);
    assert_eq!(list_row(&h), "README.md");
}

#[test]
fn the_last_folder_of_a_section_is_not_toggled_back_by_accident() {
    let mut h = harness(working_tree(), SIZES[0]);
    // Leave only src in Unstaged, and close the folder it goes to in Staged.
    let others = [LONG_NAME, "old/removed.txt", "README.md"];
    let viewer = &mut h.state_mut().viewer;
    let mut c = (**viewer.comparison.as_ref().unwrap()).clone();
    c.files
        .retain(|f| f.staged || !others.contains(&f.path.to_str().unwrap()));
    c.files.retain(|f| !f.staged || f.path.starts_with("docs"));
    viewer.tree = Tree::new(&c, false);
    viewer.staged_tree = Tree::new(&c, true);
    viewer.selected = find_file(&c, &("src/app/main.rs".into(), false));
    let id = egui::Id::new(("sidebar_dir", &c.repo, true, std::path::Path::new("src")));
    viewer.comparison = Some(Arc::new(c));
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(&h.ctx, id, true);
    state.set_open(false);
    state.store(&h.ctx);
    type_keys(&mut h, "kk<Enter>");
    let nested = format!("{NESTED}component_view.rs");
    let both = ["src/app/main.rs", nested.as_str()];
    assert_eq!(staged_paths(&h), both);
    refresh_with(&mut h, &both);
    assert_eq!(list_row(&h), "+src/");
    type_keys(&mut h, "<Enter>");
    assert_eq!(staging(&h), 0, "only a warning");
    type_keys(&mut h, "<Enter>");
    assert_eq!(staged_paths(&h), both);
}

#[test]
fn nothing_shifts_between_staged_and_unstaged() {
    for size in SIZES {
        let mut h = harness(working_tree(), size);
        let mut places = Vec::new();
        // The same file in both sections, then one with another name.
        for (path, staged, about) in [
            ("src/app/main.rs", false, "src/app/"),
            ("src/app/main.rs", true, "src/app/"),
            ("docs/guide.md", true, "docs/   Added"),
        ] {
            let viewer = &mut h.state_mut().viewer;
            let c = viewer.comparison.clone().unwrap();
            viewer.selected = find_exact(&c, &(path.into(), staged));
            assert!(viewer.selected.is_some());
            h.run_steps(3);
            let mut left = vec![h.get_by_label(about).rect().left()];
            for label in [
                "↑ Previous",
                "↓ Next",
                "Inline",
                "Full file",
                "Open",
                "Copy",
            ] {
                left.push(h.get_by_label(label).rect().left());
            }
            places.push(left);
        }
        assert_eq!(places[0], places[1], "{size:?}");
        assert_eq!(places[0], places[2], "{size:?}");
    }
}

#[test]
fn the_code_starts_at_the_same_place_in_files_of_any_usual_length() {
    let digits = |last: u32| {
        let line = differ::git::DiffLine {
            kind: differ::git::LineKind::Context,
            old: Some(last as _),
            new: Some(last as _),
            text: "x".into(),
        };
        Prepared::new(FileDiff {
            rows: vec![line],
            summary: None,
        })
        .number_digits
    };
    assert_eq!(digits(7), digits(9999));
    assert!(digits(10_000) > digits(9999), "longer numbers still fit");
}

#[test]
fn what_git_says_about_a_file_does_not_push_the_code_down() {
    let mut h = harness(working_tree(), SIZES[0]);
    let mut show = |summary: Option<&str>| {
        let viewer = &mut h.state_mut().viewer;
        let index = viewer.selected.unwrap();
        let mut diff = viewer.cache[&index].as_ref().unwrap().diff.clone();
        diff.summary = summary.map(str::to_owned);
        let prepared = Arc::new(Prepared::new(diff));
        viewer.cache.insert(index, Ok(prepared));
        h.run_steps(3);
        let label = |text: &str| h.query_by_label(text).is_some();
        let about = (
            label("src/app/"),
            label("src/app/   old mode 100644, new mode 100755"),
        );
        let image = h.render().unwrap();
        // The code, below the tab and left of the file list.
        let sheet: Vec<_> = image
            .enumerate_pixels()
            .filter(|(x, y, _)| *x < 500 && (95..495).contains(y))
            .map(|(_, _, pixel)| pixel.0)
            .collect();
        (about, sheet)
    };
    let (about, plain) = show(None);
    assert_eq!(about, (true, false));
    let (about, new) = show(Some("new file mode 100644"));
    assert_eq!(about, (true, false), "its status says so already");
    assert!(plain == new, "the code moved");
    let (about, mode) = show(Some("old mode 100644\nnew mode 100755"));
    assert_eq!(about, (false, true));
    assert!(plain == mode, "the code moved");
}
