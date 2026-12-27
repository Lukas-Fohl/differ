//! Changed-file sidebar: folder tree or flat list, filter, line counts, staging controls.

use crate::{Viewer, status_color, theme, vim::Pane};
use differ::{
    git::{ChangedFile, Comparison, DiffStat},
    view,
};
use eframe::egui;
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

/// Id of the filter field, which keyboard shortcuts focus.
pub const FILTER_ID: &str = "sidebar_filter";

#[derive(Default)]
pub struct Tree {
    pub directories: BTreeMap<OsString, Tree>,
    pub files: Vec<(OsString, usize)>,
}

impl Tree {
    pub fn new(c: &Comparison, staged: bool) -> Self {
        let mut root = Self::default();
        for (index, file) in c
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.staged == staged)
        {
            let parts: Vec<_> = file
                .path
                .components()
                .map(|c| c.as_os_str().to_owned())
                .collect();
            let mut node = &mut root;
            for part in &parts[..parts.len().saturating_sub(1)] {
                node = node.directories.entry(part.clone()).or_default();
            }
            if let Some(name) = parts.last() {
                node.files.push((name.clone(), index));
            }
        }
        root
    }

    /// Every file beneath this directory, including nested directories.
    pub fn file_indices(&self) -> Vec<usize> {
        let mut indices: Vec<_> = self.files.iter().map(|(_, index)| *index).collect();
        for tree in self.directories.values() {
            indices.extend(tree.file_indices());
        }
        indices
    }

    /// File indices in the order the tree displays them: directories (recursively)
    /// before the files of each level. Compacting folder chains does not change it.
    pub fn ordered_indices(&self) -> Vec<usize> {
        let mut indices = Vec::new();
        for tree in self.directories.values() {
            indices.extend(tree.ordered_indices());
        }
        indices.extend(self.files.iter().map(|(_, index)| *index));
        indices
    }

    fn any_visible(&self, visible: &[bool]) -> bool {
        self.files.iter().any(|(_, index)| visible[*index])
            || self
                .directories
                .values()
                .any(|tree| tree.any_visible(visible))
    }

    fn visible_indices(&self, visible: &[bool]) -> Vec<usize> {
        let mut indices = self.ordered_indices();
        indices.retain(|index| visible[*index]);
        indices
    }
}

/// Follow a chain of directories that each hold exactly one directory and no
/// files, so `src` → `foo` → `bar` renders as one `src/foo/bar` row.
fn compact<'a>(name: &'a OsStr, tree: &'a Tree) -> (Vec<&'a OsStr>, &'a Tree) {
    let mut names = vec![name];
    let mut tree = tree;
    while tree.files.is_empty() && tree.directories.len() == 1 {
        let (child, next) = tree.directories.iter().next().unwrap();
        names.push(child);
        tree = next;
    }
    (names, tree)
}

fn display_names(names: &[&OsStr]) -> String {
    names
        .iter()
        .map(|name| name.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Which files pass the sidebar filter (literal, case-insensitive path substring).
pub fn filter_visibility(c: &Comparison, query: &str) -> Vec<bool> {
    let query = view::fold_filter_text(query.trim());
    c.files
        .iter()
        .map(|file| view::filter_matches(&query, &[&file.path.to_string_lossy()]))
        .collect()
}

/// Paths that have both staged and unstaged entries.
fn partially_staged(c: &Comparison) -> HashSet<&Path> {
    let staged: HashSet<&Path> = c
        .files
        .iter()
        .filter(|f| f.staged)
        .map(|f| f.path.as_path())
        .collect();
    c.files
        .iter()
        .filter(|f| !f.staged && staged.contains(f.path.as_path()))
        .map(|f| f.path.as_path())
        .collect()
}

fn flat_order(c: &Comparison, tree: &Tree, visible: &[bool]) -> Vec<usize> {
    let mut indices = tree.visible_indices(visible);
    indices.sort_by(|a, b| c.files[*a].path.cmp(&c.files[*b].path));
    indices
}

/// File indices in the sidebar's visual order (Staged section, then Unstaged in
/// working-tree mode), honouring the flat-list setting and the filter. Collapsed
/// folders are still included.
pub fn displayed_order(
    c: &Comparison,
    staged_tree: &Tree,
    tree: &Tree,
    flat: bool,
    filter: &str,
) -> Vec<usize> {
    let visible = filter_visibility(c, filter);
    let trees: &[&Tree] = if c.working_tree {
        &[staged_tree, tree]
    } else {
        &[tree]
    };
    trees
        .iter()
        .flat_map(|tree| {
            if flat {
                flat_order(c, tree, &visible)
            } else {
                tree.visible_indices(&visible)
            }
        })
        .collect()
}

/// Id of the persisted open state of a folder, or with `None` of a section.
fn open_state_id(c: &Comparison, staged: bool, path: Option<&Path>) -> egui::Id {
    match path {
        Some(path) => egui::Id::new(("sidebar_dir", &c.repo, staged, path)),
        None => egui::Id::new(("staging_section", &c.repo, staged)),
    }
}

fn open_state(ctx: &egui::Context, id: egui::Id) -> egui::collapsing_header::CollapsingState {
    egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, true)
}

fn set_open(ctx: &egui::Context, id: egui::Id, open: bool) {
    let mut state = open_state(ctx, id);
    state.set_open(open);
    state.store(ctx);
}

/// The (compacted) folder rows above the file at `path`, outermost first.
fn folders_above(tree: &Tree, path: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let mut prefix = PathBuf::new();
    let mut tree = tree;
    let mut parts = path.parent().into_iter().flat_map(Path::components);
    while let Some(part) = parts.next() {
        let Some((name, child)) = tree.directories.get_key_value(part.as_os_str()) else {
            break;
        };
        let (names, child) = compact(name, child);
        for _ in 1..names.len() {
            parts.next();
        }
        prefix.extend(names);
        folders.push(prefix.clone());
        tree = child;
    }
    folders
}

impl Viewer {
    /// The open-state ids of the rows a file is nested in, outermost first:
    /// its section, then its folders. Only those the sidebar shows as such.
    fn rows_above(&self, index: usize) -> Vec<egui::Id> {
        let Some(c) = &self.comparison else {
            return Vec::new();
        };
        let Some(file) = c.files.get(index) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if c.working_tree {
            ids.push(open_state_id(c, file.staged, None));
        }
        // Matching folders are always open while filtering.
        if !self.settings.flat_list && self.file_filter.trim().is_empty() {
            let tree = if file.staged {
                &self.staged_tree
            } else {
                &self.tree
            };
            ids.extend(
                folders_above(tree, &file.path)
                    .iter()
                    .map(|path| open_state_id(c, file.staged, Some(path))),
            );
        }
        ids
    }

    /// The outermost closed row hiding a file, which stands in for it.
    fn closed_row(&self, ctx: &egui::Context, index: usize) -> Option<egui::Id> {
        self.rows_above(index)
            .into_iter()
            .find(|&id| !open_state(ctx, id).is_open())
    }

    pub fn in_closed_folder(&self, ctx: &egui::Context, index: usize) -> bool {
        self.closed_row(ctx, index).is_some()
    }

    /// The rows the keyboard steps through: every file in view, and for each
    /// closed folder its first file (or the selected one, if it is in there).
    pub fn keyboard_order(&self, ctx: &egui::Context) -> Vec<usize> {
        let mut order: Vec<usize> = Vec::new();
        let Some(c) = &self.comparison else {
            return order;
        };
        let mut last_closed = None;
        // Files next to each other mostly share a folder: look it up once.
        let mut folder = None;
        for index in self.sidebar_order() {
            let file = &c.files[index];
            let here = Some((file.staged, file.path.parent()));
            let closed = if folder == here {
                last_closed
            } else {
                self.closed_row(ctx, index)
            };
            folder = here;
            if closed.is_some() && closed == last_closed {
                if self.selected == Some(index) {
                    order.pop();
                    order.push(index);
                }
            } else {
                order.push(index);
            }
            last_closed = closed;
        }
        order
    }

    /// Where the selection is in `order`, if it is in there.
    pub fn keyboard_position(&self, order: &[usize]) -> Option<usize> {
        order.iter().position(|&index| Some(index) == self.selected)
    }

    /// Close the folder around the selection; if that is closed, the next one out.
    pub fn close_folder(&self, ctx: &egui::Context) {
        let Some(index) = self.selected else {
            return;
        };
        let sections = usize::from(self.comparison.as_ref().is_some_and(|c| c.working_tree));
        let rows = self.rows_above(index);
        let open = rows
            .iter()
            .position(|&id| !open_state(ctx, id).is_open())
            .unwrap_or(rows.len());
        // Sections stay open: closing one would hide everything in it.
        if open > sections {
            set_open(ctx, rows[open - 1], false);
            crate::keys::reveal_this_frame(ctx);
        }
    }

    /// Open the closed folder that stands in for the selection. Returns false
    /// if there is none.
    pub fn open_closed_folder(&self, ctx: &egui::Context) -> bool {
        let closed = self.selected.and_then(|index| self.closed_row(ctx, index));
        if let Some(id) = closed {
            set_open(ctx, id, true);
            crate::keys::reveal_this_frame(ctx);
        }
        closed.is_some()
    }

    /// The sidebar's displayed file order, for keyboard navigation.
    pub fn sidebar_order(&self) -> Vec<usize> {
        self.comparison.as_ref().map_or_else(Vec::new, |c| {
            displayed_order(
                c,
                &self.staged_tree,
                &self.tree,
                self.settings.flat_list,
                &self.file_filter,
            )
        })
    }
}

/// Summed line counts for a group of files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub added: u64,
    pub removed: u64,
    pub lines: bool,
    pub binary: bool,
}

pub fn totals(c: &Comparison, indices: impl IntoIterator<Item = usize>) -> Totals {
    let mut totals = Totals::default();
    for index in indices {
        match c.files[index].stat {
            Some(DiffStat::Lines { added, removed }) => {
                totals.added += u64::from(added);
                totals.removed += u64::from(removed);
                totals.lines = true;
            }
            Some(DiffStat::Binary) => totals.binary = true,
            None => {}
        }
    }
    totals
}

/// `+N −M` text segments; binary-only groups read `bin`. Zero sides are omitted
/// unless both are zero.
pub fn totals_text(totals: Totals) -> Vec<(String, Option<bool>)> {
    if !totals.lines || (totals.added == 0 && totals.removed == 0) {
        return if totals.binary {
            vec![("bin".into(), None)]
        } else {
            Vec::new()
        };
    }
    let mut parts = Vec::new();
    if totals.added > 0 {
        parts.push((format!("+{}", totals.added), Some(true)));
    }
    if totals.removed > 0 {
        parts.push((format!("−{}", totals.removed), Some(false)));
    }
    parts
}

#[derive(Default)]
struct Output {
    selected: Option<usize>,
    toggle: Option<Vec<usize>>,
    open: Option<usize>,
    copy_patch: Option<usize>,
    error: Option<String>,
}

struct Context<'a> {
    c: &'a Comparison,
    staged: bool,
    flat: bool,
    filtering: bool,
    visible: &'a [bool],
    partial: &'a HashSet<&'a Path>,
    /// Why staging controls are unavailable right now, if they are.
    disabled: Option<&'static str>,
    /// Right edge of the visible list, so counts and buttons line up on every row
    /// even after a long name widened the scrollable content.
    right_edge: f32,
    /// Whether the keyboard acts on the file list.
    focused: bool,
}

impl Context<'_> {
    /// Whether the closed row over `indices` stands in for the selected file.
    fn holds_selection(&self, out: &Output, open: bool, indices: &[usize]) -> bool {
        !open && out.selected.is_some_and(|index| indices.contains(&index))
    }

    fn dir_id(&self, path: &Path) -> egui::Id {
        open_state_id(self.c, self.staged, Some(path))
    }

    fn section_id(&self) -> egui::Id {
        open_state_id(self.c, self.staged, None)
    }

    /// The staging button for a group: hidden outside the working tree.
    fn stage_button(&self, indices: &[usize], what: &str) -> Option<StageButton> {
        if !self.c.working_tree || indices.is_empty() {
            return None;
        }
        let conflicted = indices.iter().any(|&i| self.c.files[i].status == "U");
        let disabled = if conflicted {
            Some("Resolve merge conflicts before staging or unstaging".to_owned())
        } else {
            self.disabled.map(str::to_owned)
        };
        Some(StageButton {
            unstage: self.staged,
            disabled,
            hover: format!("{} {what}", if self.staged { "Unstage" } else { "Stage" }),
        })
    }

    /// Persisted open state of every (compacted) folder beneath `tree`.
    fn set_open_recursive(&self, ctx: &egui::Context, tree: &Tree, prefix: &Path, open: bool) {
        for (name, child) in &tree.directories {
            let (names, child) = compact(name, child);
            let path = names.iter().fold(prefix.to_path_buf(), |p, n| p.join(n));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ctx,
                self.dir_id(&path),
                true,
            );
            state.set_open(open);
            state.store(ctx);
            self.set_open_recursive(ctx, child, &path, open);
        }
    }
}

#[derive(Clone)]
struct StageButton {
    unstage: bool,
    disabled: Option<String>,
    hover: String,
}

struct Row<'a> {
    /// Openness of a folder caret, or `None` for rows without one.
    caret: Option<f32>,
    /// Whether clicking the caret can expand or collapse the row.
    caret_enabled: bool,
    reserve_caret: bool,
    /// Git status letter, shown as a tinted badge before the text.
    badge: Option<char>,
    text: egui::text::LayoutJob,
    marker: Option<&'static str>,
    totals: Totals,
    selected: bool,
    /// Whether the keyboard acts on the file list.
    focused: bool,
    /// Show the staging button even when the row is not hovered.
    pin_button: bool,
    dim: bool,
    button: Option<StageButton>,
    /// The file, for its plant in the garden, which takes the badge's place.
    file: Option<&'a ChangedFile>,
    /// Section headers get a bar and a dot: filled when staged, hollow when not.
    section: Option<bool>,
}

struct RowResponse {
    row: egui::Response,
    caret_clicked: bool,
    button_clicked: bool,
}

fn row_height(ui: &egui::Ui) -> f32 {
    ui.spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Button) + 4.0)
}

/// Leave the space of a row that is scrolled out of view without building it.
/// Returns false, doing nothing, if the row is in view.
fn skip_row(ui: &mut egui::Ui, right_edge: f32) -> bool {
    let height = row_height(ui);
    let min = ui.cursor().min;
    let size = egui::vec2((right_edge - min.x).max(height), height);
    if ui.is_rect_visible(egui::Rect::from_min_size(min, size)) {
        return false;
    }
    ui.allocate_space(size);
    true
}

fn row(ui: &mut egui::Ui, id: egui::Id, right_edge: f32, spec: Row<'_>) -> RowResponse {
    let dark = ui.visuals().dark_mode;
    let height = row_height(ui);
    let pad = ui.spacing().button_padding.x;
    let gap = 6.0;
    let caret_width = if spec.file.is_some() && theme::garden() {
        // Just a twig.
        6.0
    } else if spec.reserve_caret || spec.caret.is_some() {
        ui.spacing().icon_width + 2.0
    } else {
        0.0
    };
    let badge_width = if spec.badge.is_some() {
        23.0
    } else if spec.section.is_some() {
        17.0
    } else {
        0.0
    };
    let garden = theme::garden();
    // The garden's selection is bright, so everything on it is dark.
    let on_selection = garden && spec.selected && spec.focused;
    let weak = if on_selection {
        theme::palette(dark).on_accent
    } else {
        ui.visuals().weak_text_color()
    };
    let small = egui::TextStyle::Small.resolve(ui.style());
    let mut stats = egui::text::LayoutJob::default();
    for (i, (text, added)) in totals_text(spec.totals).into_iter().enumerate() {
        let color = match added {
            _ if on_selection => theme::palette(dark).on_accent,
            Some(added) => status_color(if added { 'A' } else { 'D' }, dark),
            None => weak,
        };
        let leading = if i == 0 { 0.0 } else { 4.0 };
        stats.append(
            &text,
            leading,
            egui::TextFormat::simple(small.clone(), color),
        );
    }
    let painter = ui.painter().clone();
    let mut stats = (!stats.is_empty()).then(|| painter.layout_job(stats));
    let body = egui::TextStyle::Button.resolve(ui.style());
    let mut marker = spec
        .marker
        .map(|text| painter.layout_no_wrap(text.into(), body, weak));
    let button_width = if spec.button.is_some() { height } else { 0.0 };
    // Rows always fit the pane: long names are truncated with an ellipsis.
    // When the pane is too narrow, drop the marker and then the counts so the
    // name keeps a readable minimum width.
    let width = (right_edge - ui.cursor().left()).max(height);
    let min_text = ui.text_style_height(&egui::TextStyle::Button) * if garden { 3.0 } else { 4.0 };
    let fixed = pad * 2.0 + caret_width + badge_width + gap + button_width;
    let extras = |stats: &Option<std::sync::Arc<egui::Galley>>,
                  marker: &Option<std::sync::Arc<egui::Galley>>| {
        stats.as_ref().map_or(0.0, |g| g.size().x + gap)
            + marker.as_ref().map_or(0.0, |g| g.size().x + gap)
    };
    if width - fixed - extras(&stats, &marker) < min_text {
        marker = None;
    }
    if width - fixed - extras(&stats, &marker) < min_text {
        stats = None;
    }
    let right_width = extras(&stats, &marker) + button_width;
    let mut job = spec.text;
    job.wrap = egui::text::TextWrapping::truncate_at_width(
        (width - pad * 2.0 - caret_width - badge_width - gap - right_width).max(16.0),
    );
    let text = painter.layout_job(job);
    let (_, rect) = ui.allocate_space(egui::vec2(width, height));
    let response = ui.interact(rect, id, egui::Sense::click());
    crate::keys::reveal_if_requested(&response, spec.selected);
    let pointer_inside = ui.rect_contains_pointer(rect);
    let visuals = ui.visuals();
    if garden {
        // From the main root, or from the line egui draws for the folder.
        let list = ui.clip_rect().left() + ui.visuals().clip_rect_margin;
        let panel = list - crate::garden::ROOT_SPACE;
        let painter = painter.with_clip_rect(ui.clip_rect().with_min_x(panel));
        let indent = ui.spacing().indent;
        let nested = rect.left() - list > indent * 0.5;
        let parent = nested.then(|| rect.left() - indent * 0.5);
        let to = if spec.caret.is_some() || spec.section.is_some() {
            pad
        } else {
            pad + caret_width - 3.0
        };
        let to = egui::pos2(rect.left() + to, rect.center().y);
        crate::garden::side_root(&painter, panel, parent, to);
    } else if spec.section.is_some() {
        painter.rect_filled(rect, theme::radius(), theme::palette(dark).raised);
    }
    if spec.selected {
        // Grey while the keyboard acts on the diff.
        let (fill, mark) = if spec.focused {
            (visuals.selection.bg_fill, visuals.selection.stroke.color)
        } else {
            (
                visuals.widgets.hovered.weak_bg_fill,
                visuals.weak_text_color().gamma_multiply(0.6),
            )
        };
        painter.rect_filled(rect, theme::radius(), fill);
        if !garden {
            let bar = rect.shrink2(egui::vec2(0.0, 5.0));
            painter.rect_filled(bar.with_max_x(bar.left() + 3.0), 1.5, mark);
        }
    } else if pointer_inside && !spec.dim {
        painter.rect_filled(
            rect,
            8.0,
            visuals.widgets.hovered.weak_bg_fill.gamma_multiply(0.6),
        );
    }
    let ink = if spec.dim || on_selection {
        weak
    } else {
        visuals.text_color()
    };
    let mut x = rect.left() + pad;
    let mut caret_clicked = false;
    if let Some(openness) = spec.caret {
        // The caret is its own button, on top of the row, so clicks on it never
        // count as (double-)clicks on the row.
        if spec.caret_enabled {
            let button_rect =
                egui::Rect::from_min_max(rect.min, egui::pos2(x + caret_width, rect.bottom()))
                    .shrink(1.0);
            let response = ui.interact(button_rect, id.with("caret"), egui::Sense::click());
            if response.hovered() {
                painter.rect_filled(
                    button_rect,
                    theme::radius(),
                    ui.visuals().widgets.active.bg_fill,
                );
            }
            caret_clicked = response
                .on_hover_text(if openness > 0.5 { "Collapse" } else { "Expand" })
                .clicked();
        }
        let center = egui::pos2(x + caret_width / 2.0 - 2.0, rect.center().y);
        theme::chevron(&painter, center, openness, weak);
    }
    x += caret_width;
    if let Some(staged) = spec.section {
        let center = egui::pos2(x + 5.0, rect.center().y);
        let color = |status| {
            if spec.dim {
                weak
            } else {
                status_color(status, dark)
            }
        };
        if staged {
            painter.circle_filled(center, 4.5, color('A'));
        } else {
            painter.circle_stroke(center, 3.75, egui::Stroke::new(1.5, color('M')));
        }
        x += badge_width;
    }
    if garden && let Some(file) = spec.file {
        let center = egui::pos2(x + 9.0, rect.center().y);
        crate::garden::icon(ui, &painter, file, center, 23.0);
        x += badge_width;
    } else if let Some(status) = spec.badge {
        let badge = egui::Rect::from_center_size(
            egui::pos2(x + 8.0, rect.center().y),
            egui::vec2(16.0, 16.0),
        );
        let color = status_color(status, dark);
        painter.rect_filled(badge, 3.0, color.gamma_multiply(0.18));
        painter.text(
            badge.center(),
            egui::Align2::CENTER_CENTER,
            status,
            small,
            color,
        );
        x += badge_width;
    }
    let at = egui::pos2(x, rect.center().y - text.size().y / 2.0);
    if on_selection {
        painter.galley_with_override_text_color(at, text, ink);
    } else {
        painter.galley(at, text, ink);
    }
    let mut right = rect.right() - pad;
    let mut button_clicked = false;
    if let Some(button) = spec.button {
        let button_rect = egui::Rect::from_center_size(
            egui::pos2(right - button_width / 2.0, rect.center().y),
            egui::vec2(button_width - 2.0, height - 2.0),
        );
        right -= button_width;
        if pointer_inside || spec.selected || spec.pin_button {
            let enabled = button.disabled.is_none();
            let sense = if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let response = ui.interact(button_rect, id.with("stage"), sense);
            if enabled && response.hovered() {
                painter.rect_filled(
                    button_rect,
                    theme::radius(),
                    ui.visuals().widgets.active.bg_fill,
                );
            }
            painter.text(
                button_rect.center(),
                egui::Align2::CENTER_CENTER,
                if button.unstage { "−" } else { "+" },
                egui::TextStyle::Button.resolve(ui.style()),
                if enabled {
                    ink
                } else {
                    weak.gamma_multiply(0.6)
                },
            );
            let response = match &button.disabled {
                Some(reason) => response.on_hover_text(reason.as_str()),
                None => response.on_hover_text(button.hover.as_str()),
            };
            button_clicked = enabled && response.clicked();
        }
    }
    if let Some(stats) = stats {
        right -= gap;
        let size = stats.size();
        painter.galley(
            egui::pos2(right - size.x, rect.center().y - size.y / 2.0),
            stats,
            weak,
        );
        right -= size.x;
    }
    if let Some(marker) = marker {
        right -= gap;
        let size = marker.size();
        painter.galley(
            egui::pos2(right - size.x, rect.center().y - size.y / 2.0),
            marker,
            weak,
        );
    }
    RowResponse {
        row: response,
        caret_clicked,
        button_clicked,
    }
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Open containing folder"
    }
}

/// Open the system file manager at `relative` (or its nearest existing folder)
/// without waiting for it.
pub fn reveal(repo: &Path, relative: &Path) -> Result<(), String> {
    let target = repo.join(relative);
    let mut folder = if target.is_dir() {
        target.clone()
    } else {
        target
            .parent()
            .map_or_else(|| repo.to_path_buf(), Path::to_path_buf)
    };
    while !folder.is_dir() && folder.starts_with(repo) && folder != repo {
        if !folder.pop() {
            break;
        }
    }
    let select_file = target.is_file();
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        if select_file {
            command.arg("-R").arg(&target);
        } else {
            command.arg(&folder);
        }
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("explorer");
        if select_file {
            let mut select = OsString::from("/select,");
            select.push(target.as_os_str());
            command.arg(select);
        } else {
            command.arg(&folder);
        }
        command
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = {
        let _ = select_file;
        let mut command = std::process::Command::new("xdg-open");
        command.arg(&folder);
        command
    };
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not open {}: {error}", folder.display()))?;
    // Reap the file manager launcher without blocking the UI.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn copy_menu(ui: &mut egui::Ui, out: &mut Output, repo: &Path, path: &Path, file: bool) {
    if ui.button("Copy path").clicked() {
        ui.ctx().copy_text(path.to_string_lossy().into_owned());
        ui.close();
    }
    if file && ui.button("Copy file name").clicked() {
        let name = path.file_name().unwrap_or(path.as_os_str());
        ui.ctx().copy_text(name.to_string_lossy().into_owned());
        ui.close();
    }
    if ui.button(reveal_label()).clicked() {
        if let Err(error) = reveal(repo, path) {
            out.error = Some(error);
        }
        ui.close();
    }
}

fn stage_menu_item(
    ui: &mut egui::Ui,
    out: &mut Output,
    button: &Option<StageButton>,
    label: &str,
    indices: &[usize],
) {
    let Some(button) = button else {
        return;
    };
    let response = ui.add_enabled(button.disabled.is_none(), egui::Button::new(label));
    let response = match &button.disabled {
        Some(reason) => response.on_disabled_hover_text(reason.as_str()),
        None => response,
    };
    if response.clicked() {
        out.toggle = Some(indices.to_vec());
        ui.close();
    }
    ui.separator();
}

fn show_file(ui: &mut egui::Ui, cx: &Context, out: &mut Output, index: usize, name: &str) {
    // The selected row is always built, so the keyboard can scroll to it.
    if out.selected != Some(index) && skip_row(ui, cx.right_edge) {
        return;
    }
    let file = &cx.c.files[index];
    let status = file.status.chars().next().unwrap_or('M');
    let partial = cx.c.working_tree && cx.partial.contains(file.path.as_path());
    let button = cx.stage_button(&[index], "this file");
    let selected = out.selected == Some(index);
    let response = row(
        ui,
        egui::Id::new(("sidebar_file", &cx.c.repo, cx.staged, &file.path)),
        cx.right_edge,
        Row {
            caret: None,
            caret_enabled: false,
            reserve_caret: !cx.flat,
            section: None,
            file: Some(file),
            badge: Some(status),
            text: egui::text::LayoutJob::simple_singleline(
                name.to_owned(),
                egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            ),
            marker: match (partial, theme::garden().then_some(status)) {
                // The plant shows what the badge would, except for these.
                (true, Some('A' | '?')) => Some("◐ A"),
                (false, Some('A' | '?')) => Some("A"),
                (false, Some('D')) => Some("D"),
                (false, Some('R')) => Some("R"),
                (false, Some('U')) => Some("U"),
                (true, _) => Some("◐"),
                _ => None,
            },
            totals: totals(cx.c, [index]),
            selected,
            focused: cx.focused,
            pin_button: false,
            dim: false,
            button: button.clone(),
        },
    );
    if response.button_clicked {
        out.toggle = Some(vec![index]);
    }
    let row = response.row.on_hover_ui(|ui| {
        ui.label(file.path.to_string_lossy());
        if file.old_path != file.path {
            ui.weak(format!("Renamed from {}", file.old_path.to_string_lossy()));
        }
        if partial {
            ui.weak(if file.staged {
                "Also has unstaged changes"
            } else {
                "Also has staged changes"
            });
        }
        if let Some(button) = &button {
            ui.weak(match &button.disabled {
                Some(reason) => reason.as_str(),
                None if file.staged => "Double-click, or use the − button, to unstage this file",
                None => "Double-click, or use the + button, to stage this entire file",
            });
        }
    });
    if row.clicked() {
        out.selected = Some(index);
    }
    if row.double_clicked() && button.as_ref().is_some_and(|b| b.disabled.is_none()) {
        out.toggle = Some(vec![index]);
    }
    row.context_menu(|ui| {
        let label = if file.staged {
            "Unstage file"
        } else {
            "Stage file"
        };
        stage_menu_item(ui, out, &button, label, &[index]);
        if ui.button("Open in editor").clicked() {
            out.open = Some(index);
            ui.close();
        }
        if ui.button("Copy as patch").clicked() {
            out.copy_patch = Some(index);
            ui.close();
        }
        copy_menu(ui, out, &cx.c.repo, &file.path, true);
    });
}

fn show_tree(ui: &mut egui::Ui, cx: &Context, out: &mut Output, tree: &Tree, prefix: &Path) {
    for (name, child) in &tree.directories {
        let (names, child) = compact(name, child);
        if cx.filtering && !child.any_visible(cx.visible) {
            continue;
        }
        let path = names.iter().fold(prefix.to_path_buf(), |p, n| p.join(n));
        let id = cx.dir_id(&path);
        let mut state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
        let openness = if cx.filtering {
            1.0
        } else {
            state.openness(ui.ctx())
        };
        // An open folder never stands in for the selection.
        let open = cx.filtering || state.is_open();
        let selected = !open && cx.holds_selection(out, open, &child.file_indices());
        if !selected && skip_row(ui, cx.right_edge) {
            if cx.filtering {
                ui.indent(id, |ui| show_tree(ui, cx, out, child, &path));
            } else {
                state.show_body_unindented(ui, |ui| {
                    ui.indent(id, |ui| show_tree(ui, cx, out, child, &path));
                });
            }
            continue;
        }
        let indices = child.visible_indices(cx.visible);
        let button = cx.stage_button(&indices, "all changed files in this folder");
        let response = row(
            ui,
            id.with("row"),
            cx.right_edge,
            Row {
                caret: Some(openness),
                // Matching folders are always expanded while filtering.
                caret_enabled: !cx.filtering,
                reserve_caret: true,
                section: None,
                file: None,
                badge: None,
                text: egui::text::LayoutJob::simple_singleline(
                    display_names(&names),
                    egui::TextStyle::Button.resolve(ui.style()),
                    ui.visuals().text_color(),
                ),
                marker: None,
                totals: totals(cx.c, indices.iter().copied()),
                selected,
                focused: cx.focused,
                pin_button: false,
                dim: false,
                button: button.clone(),
            },
        );
        if response.button_clicked {
            out.toggle = Some(indices.clone());
        }
        let header = response.row.on_hover_ui(|ui| {
            ui.label(path.to_string_lossy());
            if let Some(button) = &button {
                ui.weak(match &button.disabled {
                    Some(reason) => reason.as_str(),
                    None if cx.staged => {
                        "Double-click, or use the − button, to unstage this folder"
                    }
                    None => "Double-click, or use the + button, to stage this folder",
                });
            }
        });
        if response.caret_clicked {
            state.toggle(ui);
        }
        if header.double_clicked() && button.as_ref().is_some_and(|b| b.disabled.is_none()) {
            out.toggle = Some(indices.clone());
        }
        header.context_menu(|ui| {
            let label = if cx.staged {
                "Unstage all in folder"
            } else {
                "Stage all in folder"
            };
            stage_menu_item(ui, out, &button, label, &indices);
            copy_menu(ui, out, &cx.c.repo, &path, false);
            ui.separator();
            if ui.button("Expand all").clicked() {
                state.set_open(true);
                cx.set_open_recursive(ui.ctx(), child, &path, true);
                ui.close();
            }
            if ui.button("Collapse all").clicked() {
                state.set_open(false);
                cx.set_open_recursive(ui.ctx(), child, &path, false);
                ui.close();
            }
        });
        if cx.filtering {
            state.store(ui.ctx());
            ui.indent(id, |ui| show_tree(ui, cx, out, child, &path));
        } else {
            state.show_body_indented(&header, ui, |ui| show_tree(ui, cx, out, child, &path));
        }
    }
    for (name, index) in &tree.files {
        if cx.visible[*index] {
            show_file(ui, cx, out, *index, &name.to_string_lossy());
        }
    }
}

fn show_files(ui: &mut egui::Ui, cx: &Context, out: &mut Output, tree: &Tree) {
    if cx.flat {
        for index in flat_order(cx.c, tree, cx.visible) {
            show_file(
                ui,
                cx,
                out,
                index,
                &cx.c.files[index].path.to_string_lossy(),
            );
        }
    } else {
        show_tree(ui, cx, out, tree, Path::new(""));
    }
}

fn show_section(ui: &mut egui::Ui, cx: &Context, out: &mut Output, tree: &Tree) {
    let total = tree.file_indices().len();
    let indices = tree.visible_indices(cx.visible);
    let title = if cx.staged { "Staged" } else { "Unstaged" };
    let count = if cx.filtering {
        format!("  {} of {total}", indices.len())
    } else {
        format!("  {total}")
    };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let weak = ui.visuals().weak_text_color();
    let empty = indices.is_empty();
    let mut text = egui::text::LayoutJob::default();
    text.append(
        title,
        0.0,
        egui::TextFormat::simple(
            theme::display(ui.ctx(), 13.0),
            if empty {
                weak
            } else {
                ui.visuals().strong_text_color()
            },
        ),
    );
    text.append(&count, 0.0, egui::TextFormat::simple(font, weak));
    let id = cx.section_id();
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    let button = cx.stage_button(
        &indices,
        if cx.staged {
            "everything"
        } else {
            "all changes"
        },
    );
    if !cx.staged {
        ui.add_space(12.0);
    }
    let response = row(
        ui,
        id.with("row"),
        cx.right_edge,
        Row {
            caret: (!empty).then(|| state.openness(ui.ctx())),
            caret_enabled: true,
            reserve_caret: true,
            section: Some(cx.staged),
            file: None,
            badge: None,
            text,
            marker: None,
            totals: totals(cx.c, indices.iter().copied()),
            selected: cx.holds_selection(out, state.is_open(), &indices),
            focused: cx.focused,
            pin_button: true,
            dim: empty,
            button: button.clone(),
        },
    );
    if empty {
        return;
    }
    if response.button_clicked {
        out.toggle = Some(indices.clone());
    }
    let header = response.row;
    if response.caret_clicked {
        state.toggle(ui);
    }
    header.context_menu(|ui| {
        let label = if cx.staged {
            "Unstage all"
        } else {
            "Stage all"
        };
        stage_menu_item(ui, out, &button, label, &indices);
        if ui.button("Expand all").clicked() {
            state.set_open(true);
            cx.set_open_recursive(ui.ctx(), tree, Path::new(""), true);
            ui.close();
        }
        if ui.button("Collapse all").clicked() {
            cx.set_open_recursive(ui.ctx(), tree, Path::new(""), false);
            ui.close();
        }
    });
    state.show_body_indented(&header, ui, |ui| show_files(ui, cx, out, tree));
}

/// Returns whether the field was left with Enter.
fn filter_field(ui: &mut egui::Ui, query: &mut String) -> bool {
    let mut entered = false;
    // Right-to-left so the clear button is placed first and the text field
    // takes exactly the remaining width; the row never exceeds the pane.
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let clear = !query.is_empty()
                && ui
                    .small_button("×")
                    .on_hover_text("Clear filter (Esc)")
                    .clicked();
            let response = ui.add(
                egui::TextEdit::singleline(query)
                    .id(egui::Id::new(FILTER_ID))
                    .hint_text("Filter files…")
                    .desired_width(ui.available_width()),
            );
            if clear {
                query.clear();
                response.request_focus();
            }
            entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                query.clear();
            }
        });
    });
    entered
}

/// The contents of the changed-files sidebar pane.
pub fn panel(ui: &mut egui::Ui, viewer: &mut Viewer, c: &Comparison, light: bool) {
    // In the garden it hangs from the tree.
    if !theme::garden() {
        crate::project_menu(ui, viewer);
    } else {
        // The roots of the tree take the place of the indentation lines.
        ui.visuals_mut().indent_has_left_vline = true;
        ui.visuals_mut().widgets.noninteractive.bg_stroke.width = 2.2;
    }
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            theme::segmented(
                ui,
                "list",
                &mut viewer.settings.flat_list,
                &[(false, "Tree"), (true, "List")],
            );
            if viewer.staging_in_progress() {
                ui.spinner().on_hover_text("Updating staging area…");
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // Line up with the project name inside its button, or make
                // way for the root.
                let garden = if theme::garden() { 14.0 } else { 0.0 };
                ui.add_space(ui.spacing().button_padding.x + garden);
                let count = match c.files.len() {
                    1 => "1 change".to_owned(),
                    count => format!("{count} changes"),
                };
                ui.add(egui::Label::new(egui::RichText::new(count).weak()).truncate());
            });
        },
    );
    ui.add_space(4.0);
    let filter_entered = filter_field(ui, &mut viewer.file_filter);
    ui.add_space(4.0);
    let filtering = !viewer.file_filter.trim().is_empty();
    let visible = filter_visibility(c, &viewer.file_filter);
    if filter_entered {
        // Back to the list, on a file that is in it.
        viewer.vim.pane = Pane::Files;
        if viewer.selected.is_none_or(|index| !visible[index]) {
            if let Some(&first) = viewer.sidebar_order().first() {
                viewer.user_select(first);
            }
        }
        crate::keys::reveal_this_frame(ui.ctx());
    }
    let partial = partially_staged(c);
    let disabled = if viewer.staging_in_progress() {
        Some("Wait for the staging area to finish updating")
    } else if viewer.refresh_error.is_some() {
        Some("Staging is unavailable until auto-refresh recovers")
    } else {
        None
    };
    let mut out = Output {
        selected: viewer.selected,
        ..Default::default()
    };
    let list = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let right_edge = ui.max_rect().right();
            let base = |staged| Context {
                c,
                staged,
                flat: viewer.settings.flat_list,
                filtering,
                visible: &visible,
                partial: &partial,
                disabled,
                right_edge,
                focused: viewer.vim.pane == Pane::Files,
            };
            if c.working_tree {
                show_section(ui, &base(true), &mut out, &viewer.staged_tree);
                show_section(ui, &base(false), &mut out, &viewer.tree);
            } else {
                show_files(ui, &base(false), &mut out, &viewer.tree);
            }
            if filtering && !visible.iter().any(|v| *v) {
                ui.add_space(4.0);
                ui.weak("No matching files");
            }
        });
    if theme::garden() {
        let mut space = list.inner_rect;
        space.min.y += list.content_size.y;
        space.min.x = ui.max_rect().left() - crate::garden::ROOT_SPACE;
        crate::garden::fox(ui, space, light);
    }
    if let Some(error) = out.error {
        viewer.toasts.error(error);
    }
    if let Some(index) = out.open {
        viewer.open_file(c, index, 1);
    }
    if let Some(index) = out.copy_patch {
        viewer.copy_patch(ui.ctx(), c, index);
    }
    if let Some(indices) = out.toggle {
        viewer.toggle_staging(&indices);
    }
    if let Some(index) = out.selected.filter(|_| viewer.selected != out.selected) {
        viewer.user_select(index);
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use differ::git::ChangedFile;

    fn comparison(paths: &[(&str, bool, Option<DiffStat>)]) -> Comparison {
        Comparison {
            repo: "/repo".into(),
            old: "INDEX".into(),
            new: "WORKTREE".into(),
            label: String::new(),
            working_tree: true,
            files: paths
                .iter()
                .map(|(path, staged, stat)| ChangedFile {
                    path: path.into(),
                    old_path: path.into(),
                    status: "M".into(),
                    staged: *staged,
                    stat: *stat,
                    ..Default::default()
                })
                .collect(),
        }
    }

    #[test]
    fn directory_indices_include_descendants_only() {
        let tree = Tree {
            files: vec![("root".into(), 0)],
            directories: BTreeMap::from([
                (
                    "dir".into(),
                    Tree {
                        files: vec![("file".into(), 1)],
                        directories: BTreeMap::from([(
                            "nested".into(),
                            Tree {
                                files: vec![("deep".into(), 2)],
                                directories: BTreeMap::new(),
                            },
                        )]),
                    },
                ),
                (
                    "other".into(),
                    Tree {
                        files: vec![("file".into(), 3)],
                        directories: BTreeMap::new(),
                    },
                ),
            ]),
        };
        assert_eq!(
            tree.directories[std::ffi::OsStr::new("dir")].file_indices(),
            vec![1, 2]
        );
        assert_eq!(tree.ordered_indices(), vec![2, 1, 3, 0]);
    }

    #[test]
    fn single_child_folder_chains_compact_into_one_row() {
        let c = comparison(&[
            ("src/foo/bar/a.rs", false, None),
            ("src/foo/bar/b.rs", false, None),
            ("src/foo/baz/c.rs", false, None),
            ("docs/deep/only/readme", false, None),
            ("top", false, None),
        ]);
        let tree = Tree::new(&c, false);
        let (names, docs) = compact(OsStr::new("docs"), &tree.directories[OsStr::new("docs")]);
        assert_eq!(display_names(&names), "docs/deep/only");
        assert_eq!(docs.files.len(), 1);
        let (names, foo) = compact(OsStr::new("src"), &tree.directories[OsStr::new("src")]);
        // `foo` holds two folders, so the chain stops there.
        assert_eq!(display_names(&names), "src/foo");
        assert_eq!(foo.directories.len(), 2);
        // A folder with a file is never merged with its child.
        let (names, _) = compact(OsStr::new("bar"), &foo.directories[OsStr::new("bar")]);
        assert_eq!(names.len(), 1);
        // Display order: directories first (alphabetically), then files.
        assert_eq!(tree.ordered_indices(), vec![3, 0, 1, 2, 4]);
    }

    #[test]
    fn filter_matches_path_substrings_and_hides_empty_folders() {
        let c = comparison(&[
            ("src/Main.rs", false, None),
            ("src/view.rs", true, None),
            ("README.md", false, None),
            ("docs/guide.md", false, None),
        ]);
        let visible = filter_visibility(&c, "MAIN");
        assert_eq!(visible, vec![true, false, false, false]);
        let tree = Tree::new(&c, false);
        assert!(tree.directories[OsStr::new("src")].any_visible(&visible));
        assert!(!tree.directories[OsStr::new("docs")].any_visible(&visible));
        assert_eq!(filter_visibility(&c, "  "), vec![true; 4]);
        assert_eq!(filter_visibility(&c, ".*"), vec![false; 4]);
        assert_eq!(
            filter_visibility(&c, "src/"),
            vec![true, true, false, false]
        );

        let staged = Tree::new(&c, true);
        assert_eq!(
            displayed_order(&c, &staged, &tree, false, ""),
            vec![1, 3, 0, 2]
        );
        assert_eq!(
            displayed_order(&c, &staged, &tree, true, ""),
            vec![1, 2, 3, 0]
        );
        assert_eq!(
            displayed_order(&c, &staged, &tree, false, ".md"),
            vec![3, 2]
        );
        assert!(displayed_order(&c, &staged, &tree, true, "nothing").is_empty());
    }

    #[test]
    fn totals_sum_lines_and_mark_binary_or_unknown_groups() {
        let lines = |added, removed| Some(DiffStat::Lines { added, removed });
        let c = comparison(&[
            ("a", false, lines(3, 1)),
            ("b", false, lines(0, 2)),
            ("bin", false, Some(DiffStat::Binary)),
            ("unknown", false, None),
        ]);
        let all = totals(&c, 0..4);
        assert_eq!(
            (all.added, all.removed, all.lines, all.binary),
            (3, 3, true, true)
        );
        let text = |indices: Vec<usize>| -> Vec<String> {
            totals_text(totals(&c, indices))
                .into_iter()
                .map(|(text, _)| text)
                .collect()
        };
        assert_eq!(text(vec![0, 1]), vec!["+3", "−3"]);
        assert_eq!(text(vec![1]), vec!["−2"]);
        assert_eq!(text(vec![2]), vec!["bin"]);
        assert!(text(vec![3]).is_empty());
        assert_eq!(text(vec![0, 2]), vec!["+3", "−1"]);
        // Pure renames and mode changes have no line count to show.
        let renamed = comparison(&[("r", true, lines(0, 0))]);
        assert!(totals_text(totals(&renamed, [0])).is_empty());
    }

    #[test]
    fn panel_renders_tree_flat_and_filtered_views() {
        let lines = Some(DiffStat::Lines {
            added: 2,
            removed: 1,
        });
        let c = std::sync::Arc::new(comparison(&[
            ("src/deep/only/a.rs", false, lines),
            ("src/deep/only/a.rs", true, lines),
            ("src/b.rs", false, Some(DiffStat::Binary)),
            (
                "a very long file name that is wider than the sidebar.txt",
                false,
                None,
            ),
        ]));
        let mut viewer = Viewer::start(
            crate::cli::Options {
                repo: Some("/nonexistent-differ-test-repository".into()),
                target: differ::git::Target::Worktree,
            },
            crate::Settings::default(),
        );
        viewer.tree = Tree::new(&c, false);
        viewer.staged_tree = Tree::new(&c, true);
        viewer.comparison = Some(c.clone());
        viewer.selected = Some(0);
        let ctx = egui::Context::default();
        for (flat, filter) in [(false, ""), (true, ""), (false, "a.RS"), (true, "none")] {
            viewer.settings.flat_list = flat;
            viewer.file_filter = filter.into();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(240.0, 400.0),
                    )),
                    events: vec![egui::Event::PointerMoved(egui::pos2(100.0, 90.0))],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| panel(ui, &mut viewer, &c, false));
                },
            );
            assert_eq!(viewer.selected, Some(0));
            assert!(!viewer.staging_pending);
        }
        assert_eq!(viewer.sidebar_order(), Vec::<usize>::new());
        viewer.file_filter.clear();
        assert_eq!(viewer.sidebar_order(), vec![1, 3, 2, 0]);
        viewer.settings.flat_list = false;
        assert_eq!(viewer.sidebar_order(), vec![1, 0, 2, 3]);
    }

    #[test]
    fn partially_staged_paths_appear_in_both_sections() {
        let c = comparison(&[
            ("both", false, None),
            ("both", true, None),
            ("only staged", true, None),
            ("only unstaged", false, None),
        ]);
        let partial = partially_staged(&c);
        assert_eq!(partial.len(), 1);
        assert!(partial.contains(Path::new("both")));
    }
}
